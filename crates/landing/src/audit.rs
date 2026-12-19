// SPDX-License-Identifier: GPL-3.0-or-later

//! The dropped-line audit. When a task's merge with the base resolved a conflict, every
//! line the base added since the merge base must still be in the result, unless the
//! task's own diff removed it or the task listed it as a deliberate removal.
//!
//! A line is kept when it is there exactly, or, for a line of at least [`MIN_TOKENS`]
//! identifier or number tokens, when all its tokens appear together within [`WINDOW`]
//! adjacent lines of the result: that accepts a line both sides edited or one that was
//! re-wrapped. A line is also kept when it is, exactly, a line of another file the task
//! changed: the task moved it there (a file split in two). Blank lines, lines with no word character and `source-hash:` lines
//! (regeneration rewrites them) are ignored.
//!
//! The rules are pure ([`unkept`]); [`audit`] gathers the diffs and file contents from git.

use crate::git::GitError;
use crate::proc;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::mpsc;

/// A line needs this many tokens to be matched by token window rather than exactly.
pub const MIN_TOKENS: usize = 3;
/// How many adjacent result lines may hold a line's tokens together.
pub const WINDOW: usize = 3;
/// The feedback names at most this many lines.
pub const MAX_LISTED: usize = 20;

/// A base line the result no longer has.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Dropped {
    pub file: String,
    pub line: String,
}

/// A line the task says it removes on purpose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removal {
    pub file: String,
    pub line: String,
}

/// Lines of a `git diff -U0`, by file: the `+` lines and the `-` lines. Only lines
/// inside a hunk count, so the `---`/`+++` file headers are never taken for content.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: BTreeMap<String, Vec<String>>,
    pub removed: BTreeMap<String, BTreeSet<String>>,
}

/// Parse the text of `git diff -U0 --no-renames`.
pub fn parse_diff(diff: &str) -> Changes {
    let mut out = Changes::default();
    let mut file: Option<String> = None;
    let mut in_hunk = false;
    let mut old_name: Option<String> = None;
    for l in diff.split('\n') {
        if !in_hunk || l.starts_with("diff --git ") {
            if l.starts_with("diff --git ") {
                in_hunk = false;
                file = None;
                old_name = None;
            } else if let Some(n) = l.strip_prefix("--- ") {
                old_name = n.strip_prefix("a/").map(String::from);
            } else if let Some(n) = l.strip_prefix("+++ ") {
                file = match n.strip_prefix("b/") {
                    Some(n) => Some(n.to_string()),
                    None => old_name.clone(), // +++ /dev/null: a deleted file
                };
            } else if l.starts_with("@@") {
                in_hunk = true;
            }
            continue;
        }
        if l.starts_with("@@") {
            continue;
        }
        let Some(f) = &file else { continue };
        if let Some(t) = l.strip_prefix('+') {
            out.added.entry(f.clone()).or_default().push(t.to_string());
        } else if let Some(t) = l.strip_prefix('-') {
            out.removed
                .entry(f.clone())
                .or_default()
                .insert(t.to_string());
        }
    }
    out
}

/// Identifier tokens (a letter or underscore, then letters, digits, underscores) and
/// number tokens (a run of digits).
pub fn tokens(line: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut BTreeSet<String>| {
        if !cur.is_empty() {
            out.insert(std::mem::take(cur));
        }
    };
    for ch in line.chars() {
        let word = ch.is_ascii_alphanumeric() || ch == '_';
        if !word {
            flush(&mut cur, &mut out);
            continue;
        }
        let starts_number = cur.chars().next().is_some_and(|c| c.is_ascii_digit());
        if starts_number && !ch.is_ascii_digit() {
            // `12abc`: the number ends, an identifier starts.
            flush(&mut cur, &mut out);
        }
        cur.push(ch);
    }
    flush(&mut cur, &mut out);
    out
}

fn ignored(line: &str) -> bool {
    let t = line.trim();
    t.is_empty()
        || !t.chars().any(|c| c.is_alphanumeric() || c == '_')
        || t.contains("source-hash:")
}

/// What the result of one file holds, ready to be asked about.
struct Haystack {
    exact: HashSet<String>,
    windows: Vec<BTreeSet<String>>,
}

impl Haystack {
    fn new(text: &str) -> Haystack {
        let lines: Vec<&str> = text.lines().collect();
        let toks: Vec<BTreeSet<String>> = lines.iter().map(|l| tokens(l)).collect();
        let windows = (0..lines.len())
            .map(|i| {
                toks[i..(i + WINDOW).min(lines.len())]
                    .iter()
                    .flatten()
                    .cloned()
                    .collect()
            })
            .collect();
        Haystack {
            exact: lines.iter().map(|l| l.to_string()).collect(),
            windows,
        }
    }

    fn has(&self, line: &str) -> bool {
        // A CRLF file's diff lines keep their `\r`; `text.lines()` strips it.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if self.exact.contains(line) {
            return true;
        }
        let t = tokens(line);
        t.len() >= MIN_TOKENS && self.windows.iter().any(|w| t.is_subset(w))
    }
}

/// The base's added lines that the result lost. `base_added` and `task_removed` come
/// from [`parse_diff`]; `read(file)` is the file's text in the result (`None`: it does
/// not exist there). A line the task's own diff removed, or listed in `deliberate`, is
/// not reported. Sorted by file, then in the order the base added them.
pub fn unkept(
    base_added: &BTreeMap<String, Vec<String>>,
    task_removed: &BTreeMap<String, BTreeSet<String>>,
    deliberate: &[Removal],
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<Dropped> {
    unkept_or_moved(base_added, task_removed, deliberate, read, &Vec::new)
}

/// [`unkept`], where a line missing from its own file is also kept when it is, trimmed, a
/// whole line of another file the task changed: `moved_to` names those files, and `read`
/// gives their text in the result. That accepts a line the task moved to another file (a
/// file split in two) and nothing looser: the line must be there exactly, and only in a file
/// the task wrote. `moved_to` is called, and those files read, only once a line is missing
/// from its own file, which is rare: reading every changed file for every merge of the base
/// took minutes per task on a long-lived branch (s429).
pub fn unkept_or_moved(
    base_added: &BTreeMap<String, Vec<String>>,
    task_removed: &BTreeMap<String, BTreeSet<String>>,
    deliberate: &[Removal],
    read: &dyn Fn(&str) -> Option<String>,
    moved_to: &dyn Fn() -> Vec<String>,
) -> Vec<Dropped> {
    let mut moved: Option<Vec<(String, HashSet<String>)>> = None;
    let mut out = vec![];
    for (file, lines) in base_added {
        let mut hay: Option<Haystack> = None;
        let mut seen = HashSet::new();
        for line in lines {
            if ignored(line) || !seen.insert(line.as_str()) {
                continue;
            }
            if task_removed.get(file).is_some_and(|s| s.contains(line)) {
                continue;
            }
            if deliberate
                .iter()
                .any(|r| r.file == *file && r.line.trim() == line.trim())
            {
                continue;
            }
            let h = hay.get_or_insert_with(|| Haystack::new(&read(file).unwrap_or_default()));
            if h.has(line) {
                continue;
            }
            let others = moved.get_or_insert_with(|| {
                moved_to()
                    .into_iter()
                    .filter_map(|f| {
                        let text = read(&f)?;
                        let set = text.lines().map(|l| l.trim().to_string()).collect();
                        Some((f, set))
                    })
                    .collect()
            });
            let elsewhere = others
                .iter()
                .any(|(f, set)| f != file && set.contains(line.trim()));
            if !elsewhere && !module_generated(file, line, read) {
                out.push(Dropped {
                    file: file.clone(),
                    line: line.clone(),
                });
            }
        }
    }
    out
}

/// Is `line` a retired `mod x;` of a file that is now a generated root, with the module's file
/// still in the result? Then the generator lists it and the line is not lost.
fn module_generated(file: &str, line: &str, read: &dyn Fn(&str) -> Option<String>) -> bool {
    let Some(name) = crate::resolve::module_name(line) else {
        return false;
    };
    if !read(file).is_some_and(|t| crate::resolve::generated_root(&t)) {
        return false;
    }
    let dir = Path::new(file).parent().unwrap_or(Path::new(""));
    crate::resolve::module_file(name, &|p| {
        read(&dir.join(p).to_string_lossy().replace('\\', "/")).is_some()
    })
}

fn diff_text(repo: &Path, range: &str) -> Result<String, GitError> {
    let args = [
        "-c",
        "core.quotepath=off",
        "diff",
        "-U0",
        "--no-color",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        range,
    ];
    // Not `git::run`, which trims: a first or last line must match exactly.
    let out = proc::output(
        crate::git::command_in(repo).args(args).current_dir(repo),
        crate::git::default_deadline(),
    );
    match out {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => Err(failed(
            &args,
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )),
        Err(e) => Err(failed(&args, format!("{e:?}"))),
    }
}

fn failed(args: &[&str], stderr: String) -> GitError {
    GitError {
        args: args.iter().map(|s| s.to_string()).collect(),
        code: None,
        stderr,
        timed_out: false,
    }
}

fn file_at(repo: &Path, rev: &str, file: &str) -> Option<String> {
    let spec = format!("{rev}:{file}");
    let o = proc::output(
        crate::git::command_in(repo)
            .args(["show", &spec])
            .current_dir(repo),
        crate::git::default_deadline(),
    )
    .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// What the watchdog of a [`CatFile`] is told around each request.
enum Beat {
    Start,
    Done,
}

/// One long-lived `git cat-file --batch`: a request is `<rev>:<path>`, the reply
/// `<sha> <type> <size>\n<content>\n` or `<spec> missing\n`. A request that takes longer
/// than the git deadline gets the process group killed by a watchdog thread, which makes the
/// blocked read fail.
struct CatFile {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    beat: Option<mpsc::Sender<Beat>>,
    watchdog: Option<std::thread::JoinHandle<()>>,
}

/// What one request came to.
enum Reply {
    Blob(Vec<u8>),
    Missing,
    /// Not a blob (a tree, a submodule): the caller asks `git show` as before.
    Other,
}

impl CatFile {
    fn start(repo: &Path) -> std::io::Result<CatFile> {
        let mut cmd = crate::git::command_in(repo);
        cmd.args(["cat-file", "--batch"])
            .current_dir(repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = mason_platform::process::spawn_group(&mut cmd)?;
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().expect("piped"));
        let pid = child.id();
        let limit = crate::git::default_deadline();
        let (tx, rx) = mpsc::channel::<Beat>();
        let watchdog = std::thread::Builder::new()
            .name("cat-file-watchdog".into())
            .spawn(move || {
                // Idle until a request starts; then it has `limit` to finish.
                while let Ok(Beat::Start) = rx.recv() {
                    match rx.recv_timeout(limit) {
                        Ok(_) => {}
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let _ = mason_platform::process::signal_group(
                                pid,
                                mason_platform::process::Signal::Kill,
                            );
                            return;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
            })?;
        Ok(CatFile {
            child,
            stdin,
            out,
            beat: Some(tx),
            watchdog: Some(watchdog),
        })
    }

    fn request(&mut self, spec: &str) -> std::io::Result<Reply> {
        if let Some(t) = &self.beat {
            let _ = t.send(Beat::Start);
        }
        let r = self.exchange(spec);
        if let Some(t) = &self.beat {
            let _ = t.send(Beat::Done);
        }
        r
    }

    fn exchange(&mut self, spec: &str) -> std::io::Result<Reply> {
        let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
        let stdin = self.stdin.as_mut().ok_or_else(|| bad("closed"))?;
        stdin.write_all(spec.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        let mut head = String::new();
        if self.out.read_line(&mut head)? == 0 {
            return Err(bad("git cat-file ended"));
        }
        let head = head.trim_end_matches('\n');
        if head.ends_with(" missing") || head.ends_with(" ambiguous") {
            return Ok(Reply::Missing);
        }
        let mut f = head.rsplitn(3, ' ');
        let (size, kind) = (f.next(), f.next());
        let size: usize = size
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad("unreadable header"))?;
        let mut body = vec![0u8; size + 1];
        self.out.read_exact(&mut body)?;
        if kind != Some("blob") {
            return Ok(Reply::Other);
        }
        body.pop();
        Ok(Reply::Blob(body))
    }
}

impl Drop for CatFile {
    fn drop(&mut self) {
        self.stdin = None;
        self.beat = None;
        if let Some(h) = self.watchdog.take() {
            let _ = h.join();
        }
        // Not reaped yet, so the group id is still ours to signal.
        let _ = mason_platform::process::signal_group(
            self.child.id(),
            mason_platform::process::Signal::Kill,
        );
        let _ = self.child.wait();
    }
}

/// Reads files at revisions of one repository through a single `git cat-file --batch`,
/// started on the first read: an audit used to spawn one `git show` per file. Anything the
/// batch cannot answer (it failed or timed out, a path with a newline, a non-blob) is
/// asked of `git show`, so the answers are those of [`file_at`].
pub struct FileReader {
    repo: PathBuf,
    cat: RefCell<Option<CatFile>>,
    broken: std::cell::Cell<bool>,
}

impl FileReader {
    pub fn new(repo: &Path) -> FileReader {
        FileReader {
            repo: repo.to_path_buf(),
            cat: RefCell::new(None),
            broken: std::cell::Cell::new(false),
        }
    }

    /// `file` at `rev`: `None` when it is not there (or cannot be read), as `git show` says.
    pub fn read(&self, rev: &str, file: &str) -> Option<String> {
        let spec = format!("{rev}:{file}");
        if self.broken.get() || spec.contains('\n') {
            return file_at(&self.repo, rev, file);
        }
        let mut slot = self.cat.borrow_mut();
        if slot.is_none() {
            match CatFile::start(&self.repo) {
                Ok(c) => *slot = Some(c),
                Err(_) => {
                    self.broken.set(true);
                    return file_at(&self.repo, rev, file);
                }
            }
        }
        match slot.as_mut().expect("started").request(&spec) {
            Ok(Reply::Blob(b)) => Some(String::from_utf8_lossy(&b).into_owned()),
            Ok(Reply::Missing) => None,
            Ok(Reply::Other) => file_at(&self.repo, rev, file),
            Err(_) => {
                *slot = None;
                self.broken.set(true);
                file_at(&self.repo, rev, file)
            }
        }
    }
}

/// Audit a resolved merge: what the base (`base`) added since `merge_base` against
/// what `result` holds. `task` is the task's side of the merge: lines its diff from
/// `merge_base` removed are its own business. `later_base` is the base's current tip:
/// lines the base itself removed after `base` are not the task's to keep.
pub fn audit(
    repo: &Path,
    merge_base: &str,
    base: &str,
    task: &str,
    later_base: Option<&str>,
    result: &str,
    deliberate: &[Removal],
) -> Result<Vec<Dropped>, GitError> {
    audit_since(
        repo, merge_base, base, task, later_base, None, result, deliberate,
    )
}

/// [`audit`] that also excuses what the base removed between `base` and `last_merged`, the
/// newest base commit the task's branch has merged (#2132). A line the base removed and
/// later restored is in `base` and in the tip, yet a branch that merged the removal and not
/// the restore lacks it: the base took it, not the task.
#[allow(clippy::too_many_arguments)]
pub fn audit_since(
    repo: &Path,
    merge_base: &str,
    base: &str,
    task: &str,
    later_base: Option<&str>,
    last_merged: Option<&str>,
    result: &str,
    deliberate: &[Removal],
) -> Result<Vec<Dropped>, GitError> {
    audit_since_with(
        &FileReader::new(repo),
        repo,
        merge_base,
        base,
        task,
        later_base,
        last_merged,
        result,
        deliberate,
    )
}

/// [`audit_since`] reading files through `reader`, so many audits of one repository share
/// one `git cat-file` process.
#[allow(clippy::too_many_arguments)]
pub fn audit_since_with(
    reader: &FileReader,
    repo: &Path,
    merge_base: &str,
    base: &str,
    task: &str,
    later_base: Option<&str>,
    last_merged: Option<&str>,
    result: &str,
    deliberate: &[Removal],
) -> Result<Vec<Dropped>, GitError> {
    let added = parse_diff(&diff_text(repo, &format!("{merge_base}..{base}"))?).added;
    if added.is_empty() {
        return Ok(vec![]);
    }
    let mut removed = parse_diff(&diff_text(repo, &format!("{merge_base}..{task}"))?).removed;
    if let Some(tip) = later_base {
        for (f, s) in parse_diff(&diff_text(repo, &format!("{base}..{tip}"))?).removed {
            removed.entry(f).or_default().extend(s);
        }
    }
    if let Some(last) = last_merged {
        for (f, s) in parse_diff(&diff_text(repo, &format!("{base}..{last}"))?).removed {
            removed.entry(f).or_default().extend(s);
        }
    }
    // The files the task's side changed beyond this base commit: where it may have moved a
    // line the base added (a file split in two). Listed only if a line is missing.
    let moved_to = || {
        diff_text(repo, &format!("{base}..{result}"))
            .map(|d| parse_diff(&d).added.into_keys().collect())
            .unwrap_or_default()
    };
    Ok(unkept_or_moved(
        &added,
        &removed,
        deliberate,
        &|f| reader.read(result, f),
        &moved_to,
    ))
}

/// A base line the task's merge changed in place: the line is gone and the same hunk of
/// the merge's diff against the base added `replacement` instead.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Replaced {
    pub file: String,
    pub line: String,
    pub replacement: String,
}

/// One hunk of a `git diff -U0`: the lines it removed and the lines it added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

/// Parse the text of `git diff -U0 --no-renames` into hunks, by file.
pub fn parse_hunks(diff: &str) -> BTreeMap<String, Vec<Hunk>> {
    let mut out: BTreeMap<String, Vec<Hunk>> = BTreeMap::new();
    let mut file: Option<String> = None;
    let mut in_hunk = false;
    let mut old_name: Option<String> = None;
    for l in diff.split('\n') {
        if l.starts_with("diff --git ") {
            in_hunk = false;
            file = None;
            old_name = None;
        } else if !in_hunk {
            if let Some(n) = l.strip_prefix("--- ") {
                old_name = n.strip_prefix("a/").map(String::from);
            } else if let Some(n) = l.strip_prefix("+++ ") {
                file = match n.strip_prefix("b/") {
                    Some(n) => Some(n.to_string()),
                    None => old_name.clone(),
                };
            } else if l.starts_with("@@") {
                in_hunk = true;
                if let Some(f) = &file {
                    out.entry(f.clone()).or_default().push(Hunk::default());
                }
            }
        } else if l.starts_with("@@") {
            if let Some(f) = &file {
                out.entry(f.clone()).or_default().push(Hunk::default());
            }
        } else if let Some(h) = file.as_ref().and_then(|f| out.get_mut(f)?.last_mut()) {
            if let Some(t) = l.strip_prefix('+') {
                h.added.push(t.to_string());
            } else if let Some(t) = l.strip_prefix('-') {
                h.removed.push(t.to_string());
            }
        }
    }
    out
}

/// Of the dropped lines, those the merge replaced in place. `merge_diff` is the hunks of
/// the merge's diff against the base. A line with no hunk that both removes it and adds
/// something is not here: it was lost, not rewritten.
pub fn replaced_in(dropped: &[Dropped], merge_diff: &BTreeMap<String, Vec<Hunk>>) -> Vec<Replaced> {
    dropped
        .iter()
        .filter_map(|d| {
            let h = merge_diff
                .get(&d.file)?
                .iter()
                .find(|h| !h.added.is_empty() && h.removed.iter().any(|r| r == &d.line))?;
            Some(Replaced {
                file: d.file.clone(),
                line: d.line.clone(),
                replacement: h.added.join("\n"),
            })
        })
        .collect()
}

/// [`replaced_in`] for a merge in a repository: `base` is the base commit the lines came
/// from and `result` the task's tree.
pub fn replacements(
    repo: &Path,
    base: &str,
    result: &str,
    dropped: &[Dropped],
) -> Result<Vec<Replaced>, GitError> {
    if dropped.is_empty() {
        return Ok(vec![]);
    }
    let hunks = parse_hunks(&diff_text(repo, &format!("{base}..{result}"))?);
    Ok(replaced_in(dropped, &hunks))
}

/// What the reviewer is shown: each pair, and how to settle it.
pub fn review_block(pairs: &[Replaced]) -> String {
    let mut s = String::from(
        "Lines the base had landed that this change's merge with the base replaced. For each \
         pair, decide whether the task's own purpose calls for the rewrite. If every one does, \
         approve and list each pair under `removes` ({file, line, reason}) with your reason, \
         where `line` is the base line. If any is a mistake, answer \"changes\" and name it in \
         a finding.\n",
    );
    for p in pairs.iter().take(MAX_LISTED) {
        s.push_str(&format!(
            "\n{}:\n  base:        {}\n  replaced by: {}",
            p.file,
            p.line.trim_end(),
            p.replacement.replace('\n', "\n               ").trim_end()
        ));
    }
    if pairs.len() > MAX_LISTED {
        s.push_str(&format!("\n... and {} more", pairs.len() - MAX_LISTED));
    }
    s
}

/// How [`reason`] starts.
pub const REASON_PREFIX: &str = "conflict resolution dropped";

/// The one-line reason for a send-back.
pub fn reason(d: &[Dropped]) -> String {
    let files: BTreeSet<&str> = d.iter().map(|x| x.file.as_str()).collect();
    format!(
        "{REASON_PREFIX} {} landed line(s) in: {}",
        d.len(),
        files.into_iter().collect::<Vec<_>>().join(", ")
    )
}

/// What the agent is told: each file and line, at most [`MAX_LISTED`].
pub fn feedback(d: &[Dropped]) -> String {
    let mut s = String::from(
        "Your resolution of a merge with the base branch dropped lines the base had already \
         landed. Restore each one, or, if your task's change removes it on purpose, list it \
         under `removes` ({file, line, reason}) when you submit.\n",
    );
    for x in d.iter().take(MAX_LISTED) {
        s.push_str(&format!("\n{}: {}", x.file, x.line.trim_end()));
    }
    if d.len() > MAX_LISTED {
        s.push_str(&format!("\n... and {} more", d.len() - MAX_LISTED));
    }
    s
}

/// A ready-to-paste `removes` array for the lines the task's own diff replaced: one
/// `{"file","line","reason"}` entry each, `reason` left to fill in. Empty when none.
pub fn removes_block(pairs: &[Replaced]) -> String {
    if pairs.is_empty() {
        return String::new();
    }
    let entries: Vec<serde_json::Value> = pairs
        .iter()
        .take(MAX_LISTED)
        .map(|p| serde_json::json!({"file": p.file, "line": p.line, "reason": "<fill in>"}))
        .collect();
    serde_json::to_string_pretty(&entries).unwrap_or_default()
}

/// [`feedback`] plus, for the dropped lines the task's own change replaced, the `removes`
/// entries to paste if the replacement was on purpose.
pub fn feedback_with(d: &[Dropped], replaced: &[Replaced]) -> String {
    let mut s = feedback(d);
    if replaced.is_empty() {
        return s;
    }
    s.push_str(
        "\n\nThese listed lines were replaced by a changed line at the same place in your \
         diff. If your change replaced them on purpose, paste these entries into `removes` \
         when you submit, replacing <fill in> with the reason. If it did not, restore the \
         lines instead.\n",
    );
    for p in replaced.iter().take(MAX_LISTED) {
        s.push_str(&format!(
            "\n{}:\n  was:         {}\n  replaced by: {}",
            p.file,
            p.line.trim_end(),
            p.replacement.replace('\n', "\n               ").trim_end()
        ));
    }
    s.push_str("\n\nremoves:\n");
    s.push_str(&removes_block(replaced));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_repo() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = std::fs::canonicalize(d.path()).unwrap();
        crate::git::run(&p, &["init", "-q", "-b", "main"]).unwrap();
        (d, p)
    }

    fn commit_files(p: &Path, files: &[(&str, &[u8])]) {
        for (n, b) in files {
            std::fs::write(p.join(n), b).unwrap();
        }
        crate::git::run(p, &["add", "-A"]).unwrap();
        crate::git::run(p, &["commit", "-q", "-m", "c"]).unwrap();
    }

    #[test]
    fn the_batch_reader_answers_like_git_show() {
        let (_d, p) = temp_repo();
        commit_files(
            &p,
            &[
                ("a.txt", b"one\ntwo\n"),
                ("nonl.txt", b"no newline at end"),
                ("bin.dat", &[0u8, 159, 146, 150, 10, 255, 0]),
                ("empty.txt", b""),
            ],
        );
        let r = FileReader::new(&p);
        for f in ["a.txt", "nonl.txt", "bin.dat", "empty.txt", "gone.txt"] {
            assert_eq!(r.read("HEAD", f), file_at(&p, "HEAD", f), "{f}");
        }
        assert_eq!(r.read("HEAD", "a.txt").as_deref(), Some("one\ntwo\n"));
        assert_eq!(
            r.read("HEAD", "nonl.txt").as_deref(),
            Some("no newline at end")
        );
        assert_eq!(r.read("HEAD", "empty.txt").as_deref(), Some(""));
        assert_eq!(r.read("HEAD", "gone.txt"), None);
        assert_eq!(r.read("nosuchrev", "a.txt"), None);
        // The one process served all of them, and still answers after misses.
        assert!(r.cat.borrow().is_some() && !r.broken.get());
        assert_eq!(r.read("HEAD", "a.txt").as_deref(), Some("one\ntwo\n"));
    }

    #[test]
    fn the_batch_reader_falls_back_for_trees_and_follows_revisions() {
        let (_d, p) = temp_repo();
        std::fs::create_dir(p.join("dir")).unwrap();
        commit_files(&p, &[("dir/x.txt", b"v1\n")]);
        let first = crate::git::run(&p, &["rev-parse", "HEAD"]).unwrap();
        commit_files(&p, &[("dir/x.txt", b"v2\n")]);
        let r = FileReader::new(&p);
        assert_eq!(r.read(&first, "dir/x.txt").as_deref(), Some("v1\n"));
        assert_eq!(r.read("HEAD", "dir/x.txt").as_deref(), Some("v2\n"));
        assert_eq!(r.read("HEAD", "dir"), file_at(&p, "HEAD", "dir"));
        assert_eq!(r.read("HEAD", "a\nb"), None);
    }

    #[test]
    fn audit_since_with_a_shared_reader_matches_audit_since() {
        let (_d, p) = temp_repo();
        commit_files(&p, &[("f.rs", b"fn run() {\n    setup();\n}\n")]);
        let mb = crate::git::run(&p, &["rev-parse", "HEAD"]).unwrap();
        commit_files(
            &p,
            &[("f.rs", b"fn run() {\n    setup();\n    added_line(1);\n}\n")],
        );
        let b = crate::git::run(&p, &["rev-parse", "HEAD"]).unwrap();
        crate::git::run(&p, &["checkout", "-q", "-b", "task", &mb]).unwrap();
        commit_files(&p, &[("f.rs", b"fn run() {\n    own();\n}\n")]);
        let t = crate::git::run(&p, &["rev-parse", "HEAD"]).unwrap();
        let plain = audit_since(&p, &mb, &b, &t, None, None, &t, &[]).unwrap();
        let shared = FileReader::new(&p);
        for _ in 0..2 {
            let with = audit_since_with(&shared, &p, &mb, &b, &t, None, None, &t, &[]).unwrap();
            assert_eq!(with, plain);
        }
        assert_eq!(plain.len(), 1);
    }

    #[test]
    fn a_crlf_file_kept_whole_drops_nothing() {
        let diff = "diff --git a/gradlew.bat b/gradlew.bat\n--- a/gradlew.bat\n+++ b/gradlew.bat\n@@ -0,0 +1,3 @@\n+@rem x\r\n+goto fail\r\n+:end\r\n";
        let ch = parse_diff(diff);
        let text = "@rem x\r\ngoto fail\r\n:end\r\n".to_string();
        let read = |_: &str| Some(text.clone());
        assert!(unkept(&ch.added, &BTreeMap::new(), &[], &read).is_empty());
    }

    #[test]
    fn a_crlf_line_really_removed_is_still_flagged() {
        let diff = "diff --git a/gradlew.bat b/gradlew.bat\n--- a/gradlew.bat\n+++ b/gradlew.bat\n@@ -0,0 +1,3 @@\n+@rem x\r\n+goto fail\r\n+:end\r\n";
        let ch = parse_diff(diff);
        let text = "@rem x\r\n:end\r\n".to_string();
        let read = |_: &str| Some(text.clone());
        let d = unkept(&ch.added, &BTreeMap::new(), &[], &read);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].file, "gradlew.bat");
        assert_eq!(d[0].line.trim_end_matches('\r'), "goto fail");
    }

    #[test]
    fn a_replaced_dropped_line_yields_a_removes_block_that_parses() {
        let diff =
            "diff --git a/f.rs b/f.rs\n--- a/f.rs\n+++ b/f.rs\n@@ -3 +3 @@\n-old line\n+new line\n";
        let d = vec![Dropped {
            file: "f.rs".into(),
            line: "old line".into(),
        }];
        let r = replaced_in(&d, &parse_hunks(diff));
        let text = feedback_with(&d, &r);
        let json = &text[text.find("removes:\n").unwrap() + 9..];
        let v: Vec<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["file"], "f.rs");
        assert_eq!(v[0]["line"], "old line");
        assert!(v[0]["reason"].is_string());
        assert_eq!(feedback_with(&d, &[]), feedback(&d));
    }

    fn one(file: &str, lines: &[&str]) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([(
            file.to_string(),
            lines.iter().map(|s| s.to_string()).collect(),
        )])
    }

    fn run(lines: &[&str], result: &str) -> Vec<String> {
        unkept(&one("f.rs", lines), &BTreeMap::new(), &[], &|_| {
            Some(result.to_string())
        })
        .into_iter()
        .map(|d| d.line)
        .collect()
    }

    #[test]
    fn a_line_rewritten_in_place_pairs_with_its_replacement() {
        let diff = "diff --git a/f.rs b/f.rs\n--- a/f.rs\n+++ b/f.rs\n@@ -3 +3 @@\n-old line\n+new line\n@@ -9 +9,0 @@\n-gone line\n";
        let d = |l: &str| Dropped {
            file: "f.rs".into(),
            line: l.into(),
        };
        let r = replaced_in(
            &[d("old line"), d("gone line"), d("other")],
            &parse_hunks(diff),
        );
        assert_eq!(
            r,
            vec![Replaced {
                file: "f.rs".into(),
                line: "old line".into(),
                replacement: "new line".into()
            }]
        );
        assert!(review_block(&r).contains("replaced by: new line"));
    }

    #[test]
    fn exact_line_is_kept() {
        assert!(run(
            &["let a = compute(x, y);"],
            "x\nlet a = compute(x, y);\ny\n"
        )
        .is_empty());
    }

    #[test]
    fn a_dropped_line_is_flagged() {
        assert_eq!(
            run(&["let a = compute(x, y);"], "x\ny\n"),
            ["let a = compute(x, y);"]
        );
    }

    #[test]
    fn a_missing_file_drops_everything() {
        let r = unkept(
            &one("f.rs", &["let a = compute(x, y);"]),
            &BTreeMap::new(),
            &[],
            &|_| None,
        );
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn a_rewrapped_line_is_kept() {
        let r = "let a = compute(\n    x,\n    y,\n);\n";
        assert!(run(&["let a = compute(x, y);"], r).is_empty());
    }

    #[test]
    fn an_argument_added_on_both_sides_is_kept() {
        assert!(run(&["let a = compute(x, y);"], "let a = compute(x, y, z);\n").is_empty());
    }

    #[test]
    fn tokens_spread_beyond_the_window_are_not_kept() {
        let r = "compute\n1\n2\n3\nx\ny\n";
        assert_eq!(run(&["compute(x, y)"], r).len(), 1);
    }

    #[test]
    fn short_lines_must_match_exactly() {
        // Two tokens: `a` and `b` are there, but not the line.
        assert_eq!(run(&["a = b;"], "a\nb\n"), ["a = b;"]);
        assert!(run(&["a = b;"], "a = b;\n").is_empty());
    }

    #[test]
    fn ignored_lines() {
        let r = run(
            &["", "   ", "});", "}", "// source-hash: abc123", "- - -"],
            "nothing\n",
        );
        assert!(r.is_empty(), "{r:?}");
    }

    #[test]
    fn a_line_the_task_removed_is_not_flagged() {
        let removed = BTreeMap::from([(
            "f.rs".to_string(),
            BTreeSet::from(["let a = compute(x, y);".to_string()]),
        )]);
        let r = unkept(
            &one("f.rs", &["let a = compute(x, y);"]),
            &removed,
            &[],
            &|_| Some(String::new()),
        );
        assert!(r.is_empty());
    }

    #[test]
    fn a_deliberate_removal_is_only_for_its_file() {
        let del = [Removal {
            file: "f.rs".into(),
            line: "  let a = compute(x, y);".into(),
        }];
        let mut base = one("f.rs", &["let a = compute(x, y);"]);
        base.insert("g.rs".into(), vec!["let a = compute(x, y);".into()]);
        let r = unkept(&base, &BTreeMap::new(), &del, &|_| Some(String::new()));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].file, "g.rs");
    }

    #[test]
    fn a_retired_module_line_in_a_generated_root_is_kept() {
        let base = one("src/lib.rs", &["mod fixagent;", "pub mod nested;"]);
        let result = |root: &'static str, files: &'static [&'static str]| {
            move |f: &str| {
                if f == "src/lib.rs" {
                    Some(root.to_string())
                } else if files.contains(&f) {
                    Some(String::new())
                } else {
                    None
                }
            }
        };
        let n = |root, files| unkept(&base, &BTreeMap::new(), &[], &result(root, files)).len();
        let files = &["src/fixagent.rs", "src/nested/mod.rs"];
        assert_eq!(n("daemon_mods!();\n", files), 0);
        // A hand-written root, or a missing file, still reports it.
        assert_eq!(n("mod other;\n", files), 2);
        assert_eq!(n("daemon_mods!();\n", &["src/fixagent.rs"]), 1);
        assert_eq!(n("daemon_mods!();\n", &[]), 2);
    }

    #[test]
    fn tokens_are_identifiers_and_numbers() {
        let t: Vec<String> = tokens("foo_1(bar, 42) + 7x").into_iter().collect();
        assert_eq!(t, ["42", "7", "bar", "foo_1", "x"]);
    }

    #[test]
    fn diff_parsing_ignores_headers() {
        let d = "diff --git a/f.rs b/f.rs\nindex 1..2 100644\n--- a/f.rs\n+++ b/f.rs\n@@ -1 +1,2 @@\n-old line\n+new line\n++ not a header\n\\ No newline at end of file\ndiff --git a/g b/g\n--- a/g\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";
        let c = parse_diff(d);
        assert_eq!(c.added["f.rs"], ["new line", "+ not a header"]);
        assert!(c.removed["f.rs"].contains("old line"));
        assert!(c.removed["g"].contains("gone"));
        assert!(!c.added.contains_key("g"));
    }

    #[test]
    fn feedback_is_capped() {
        let d: Vec<Dropped> = (0..25)
            .map(|i| Dropped {
                file: "a".into(),
                line: format!("line {i}"),
            })
            .collect();
        let f = feedback(&d);
        assert!(f.contains("a: line 19") && !f.contains("a: line 20"));
        assert!(f.contains("and 5 more"));
        assert!(reason(&d).contains("25 landed line(s) in: a"));
    }

    fn moved(base: &BTreeMap<String, Vec<String>>, file: &str, text: &str) -> usize {
        // The line's own file is empty in the result; `file`, when another one, holds `text`.
        let own = base.keys().next().cloned().unwrap_or_default();
        let read = |f: &str| {
            Some(if f == file && f != own {
                text.to_string()
            } else {
                String::new()
            })
        };
        unkept_or_moved(base, &BTreeMap::new(), &[], &read, &|| {
            vec![file.to_string()]
        })
        .len()
    }

    #[test]
    fn other_files_are_not_listed_or_read_while_every_line_is_in_its_own() {
        let base = one("f.rs", &["let a = compute(x, y);"]);
        let listed = std::cell::Cell::new(0);
        let r = unkept_or_moved(
            &base,
            &BTreeMap::new(),
            &[],
            &|_| Some("let a = compute(x, y);\n".to_string()),
            &|| {
                listed.set(listed.get() + 1);
                vec!["g.rs".to_string()]
            },
        );
        assert!(r.is_empty());
        assert_eq!(
            listed.get(),
            0,
            "nothing was missing, so nothing else was read"
        );
    }

    #[test]
    fn a_moved_line_must_be_whole_and_in_another_file() {
        let base = one("f.rs", &["let a = compute(x, y);"]);
        assert_eq!(moved(&base, "g.rs", "    let a = compute(x, y);\n"), 0);
        // Tokens spread over lines, or the line inside a longer one, are not a move.
        assert_eq!(moved(&base, "g.rs", "let a =\n    compute(x, y);\n"), 1);
        assert_eq!(moved(&base, "g.rs", "let a = compute(x, y); extra();\n"), 1);
        // The line's own file is never "another file".
        assert_eq!(moved(&base, "f.rs", "let a = compute(x, y);\n"), 1);
    }
}
