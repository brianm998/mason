// SPDX-License-Identifier: GPL-3.0-or-later
//! The passes of a run that did not end by itself: cut at its limit, stopped, stalled, crashed,
//! or lost with its host, the daemon or the machine.
//!
//! The record made as the tests finish is the host's journal: the host process writes it whether
//! or not the daemon is up. Before a run of this Mac starts, a note says what its passes would be
//! (the tree the worktree holds, the suite, the task). The note is removed when the run ends by
//! itself, which the usual records cover. Otherwise the journals are read once and what passed is
//! written to the store in one go: when the run returns, before its host is discarded, or, after a
//! restart, by [`sweep_kept_passes`].
//!
//! A pass is a whole result line. The worktree must hold the noted tree when the journal is read,
//! and, when another daemon wrote the note, no file of it may be newer than the note: otherwise
//! nothing is recorded.
//!
//! Each task also keeps the trees its runs recorded passes on, with the names that failed there
//! (`passes-seen`), so that a later round leaves out what nothing since reaches, and landing
//! finds the passes of a testing step that ended red or cut.

use super::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Mutex;

/// The file of a task's directory with the trees its runs recorded passes on.
const SEEN_FILE: &str = "passes-seen";
/// How many earlier trees of a task are looked at.
const TREES: usize = 4;

/// One caller at a time reads, replaces or removes a note.
static NOTES: Mutex<()> = Mutex::new(());

fn notes_lock() -> std::sync::MutexGuard<'static, ()> {
    NOTES.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the passes of a run on this Mac are, once its journal is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Note {
    pub key: String,
    pub project: String,
    pub task: u64,
    pub suite: String,
    pub pass_regex: String,
    pub fail_regex: String,
    pub credit_regex: Option<String>,
    pub family: String,
    pub tree: String,
    /// The `HEAD` of a testing step's run, whose worktree must hold exactly its commit; `None`
    /// for a `run_check`, which runs the worktree's files as they are.
    pub head: Option<String>,
    pub cwd: PathBuf,
    pub known: Vec<String>,
    /// The hosts that run it, or with [`Note::prefix`] none.
    pub hosts: Vec<String>,
    /// A check's host ids are this and a number.
    pub prefix: Option<String>,
    pub at_ms: u64,
    pub daemon: u32,
}

impl Note {
    fn to_json(&self) -> Value {
        json!({
            "key": self.key, "project": self.project, "task": self.task, "suite": self.suite,
            "pass_regex": self.pass_regex, "fail_regex": self.fail_regex,
            "credit_regex": self.credit_regex, "family": self.family, "tree": self.tree,
            "head": self.head, "cwd": self.cwd.to_string_lossy(), "known": self.known,
            "hosts": self.hosts, "prefix": self.prefix, "at_ms": self.at_ms,
            "daemon": self.daemon,
        })
    }

    fn from_json(v: &Value) -> Option<Note> {
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let list = |k: &str| -> Vec<String> {
            let a = v[k].as_array().into_iter().flatten();
            a.filter_map(|x| x.as_str().map(str::to_string)).collect()
        };
        Some(Note {
            key: s("key")?,
            project: s("project")?,
            task: v["task"].as_u64()?,
            suite: s("suite")?,
            pass_regex: s("pass_regex")?,
            fail_regex: s("fail_regex")?,
            credit_regex: s("credit_regex"),
            family: s("family")?,
            tree: s("tree")?,
            head: s("head"),
            cwd: PathBuf::from(s("cwd")?),
            known: list("known"),
            hosts: list("hosts"),
            prefix: s("prefix"),
            at_ms: v["at_ms"].as_u64()?,
            daemon: v["daemon"].as_u64()? as u32,
        })
    }

    fn parser(&self) -> Suite {
        let mut s = Suite::new(&self.suite, "", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(self.pass_regex.clone());
        s.fail_regex = Some(self.fail_regex.clone());
        s.credit_regex = self.credit_regex.clone();
        s
    }
}

/// The tests that passed and that failed in `text`, the output of a run that may stop anywhere,
/// read by `suite`'s parser. Only whole lines count. Where the output times its results
/// (`... ok <0.2s>`), an untimed `ok` line is no pass: with one test thread libtest prints the
/// name first, and anything that prints `ok` while the test runs would finish the line.
pub(crate) fn passes_in(suite: &Suite, known: &[String], text: &str) -> (Vec<String>, Vec<String>) {
    let text = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
    let Ok(results) = parse(suite.parser, text, suite) else {
        return (vec![], vec![]);
    };
    let mut fails: BTreeSet<String> = results.failed_names().into_iter().collect();
    fails.extend(failed_lines(text));
    let (mut timed, mut untimed) = (BTreeSet::new(), BTreeSet::new());
    for l in text.lines() {
        let Some(rest) = l.trim().strip_prefix("test ") else {
            continue;
        };
        if let Some(name) = rest.strip_suffix(" ... ok") {
            untimed.insert(name);
        } else if let Some((name, time)) = rest.rsplit_once(" ... ok <") {
            if time.ends_with("s>") {
                timed.insert(name);
            }
        }
    }
    let sound = |n: &str| {
        timed.is_empty()
            || !untimed.contains(n)
            || timed.contains(n)
            || n.starts_with(CARGO_ONLY_PREFIX)
    };
    let passes: BTreeSet<String> = results
        .cases
        .iter()
        .filter(|c| c.status == mason_testing::Status::Pass && !c.credited)
        .map(|c| c.name.clone())
        .filter(|n| !known.contains(n) && !fails.contains(n) && sound(n))
        .collect();
    (passes.into_iter().collect(), fails.into_iter().collect())
}

fn notes_dir(data: &Path) -> PathBuf {
    data.join("kept-passes")
}

fn note_path(data: &Path, key: &str) -> PathBuf {
    notes_dir(data).join(format!("{key}.json"))
}

fn read_note(path: &Path) -> Option<Note> {
    Note::from_json(&serde_json::from_slice(&std::fs::read(path).ok()?).ok()?)
}

/// Write `note`. One already there for the same tree stays: the run is the one it described,
/// attached to again, and the tree it started on is the one that counts.
pub(super) fn open_note(data: &Path, note: &Note) {
    let _one = notes_lock();
    let path = note_path(data, &note.key);
    if read_note(&path).is_some_and(|n| n.tree == note.tree && n.head == note.head) {
        return;
    }
    let _ = std::fs::create_dir_all(notes_dir(data));
    let _ = std::fs::write(path, note.to_json().to_string());
}

/// The run of `key` ended by itself: the usual records cover it.
pub(super) fn drop_note(data: &Path, key: &str) {
    let _one = notes_lock();
    let _ = std::fs::remove_file(note_path(data, key));
}

/// The host directories of a note's run that this run can have written: started since the note.
fn host_dirs(data: &Path, note: &Note) -> Vec<PathBuf> {
    let root = data.join("h");
    let ids: Vec<String> = match &note.prefix {
        None => note.hosts.clone(),
        Some(prefix) => std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| {
                n.strip_prefix(prefix.as_str())
                    .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect(),
    };
    ids.iter()
        .map(|id| root.join(id))
        .filter(|dir| {
            mason_step_host::registry::HostInfo::read(dir).is_ok_and(|i| i.started_ms >= note.at_ms)
        })
        .collect()
}

/// Whether a file of the worktree (tracked, or new and not ignored) was written after `at_ms`.
/// True too when that cannot be told.
fn written_since(wt: &Path, at_ms: u64) -> bool {
    let out = git::command_in(wt)
        .args(["ls-files", "-z", "-co", "--exclude-standard"])
        .output();
    let Some(out) = out.ok().filter(|o| o.status.success()) else {
        return true;
    };
    let since = std::time::UNIX_EPOCH + Duration::from_millis(at_ms);
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .any(|p| {
            let at = std::fs::symlink_metadata(wt.join(p)).and_then(|m| m.modified());
            at.map_or(true, |m| m > since)
        })
}

/// Whether the worktree still holds what the run of `note` ran.
fn unchanged(note: &Note, daemon: u32) -> bool {
    let same = match &note.head {
        Some(head) => crate::greenreuse::committed(&note.cwd)
            .is_some_and(|(h, t)| &h == head && t == note.tree),
        None => crate::greenreuse::worktree_tree(&note.cwd).as_ref() == Some(&note.tree),
    };
    same && (note.daemon == daemon || !written_since(&note.cwd, note.at_ms))
}

/// What one settled run was, and what failed in it.
#[derive(Debug)]
pub(super) struct Settled {
    pub task: u64,
    pub suite: String,
    pub step: bool,
    pub tree: String,
    pub fails: Vec<String>,
    pub passed: usize,
}

/// Read the journals of the run noted under `key` and record what passed in them, then remove the
/// note. A run whose host is still running is left alone unless `ending` says it is about to be
/// discarded.
pub(super) fn settle_note(
    store: &mason_store::Store,
    data: &Path,
    daemon: u32,
    key: &str,
    ending: bool,
) -> Option<Settled> {
    let _one = notes_lock();
    let path = note_path(data, key);
    let note = read_note(&path)?;
    let dirs = host_dirs(data, &note);
    let running = dirs.iter().any(|d| {
        mason_step_host::registry::status_of(d)
            .is_ok_and(|s| s.state == mason_step_host::registry::HostState::Running)
    });
    if running && !ending {
        return None;
    }
    let _ = std::fs::remove_file(&path);
    let suite = note.parser();
    let (mut passes, mut fails) = (BTreeSet::new(), BTreeSet::new());
    for dir in &dirs {
        let Ok(journal) = std::fs::read(dir.join("journal")) else {
            continue;
        };
        let (p, f) = passes_in(&suite, &note.known, &String::from_utf8_lossy(&journal));
        passes.extend(p);
        fails.extend(f);
    }
    if (passes.is_empty() && fails.is_empty()) || !unchanged(&note, daemon) {
        return None;
    }
    passes.retain(|n| !fails.contains(n));
    let step = note.head.is_some();
    let kind = if step { LOCAL_STEP_KIND } else { DEVELOP_KIND };
    let passes: Vec<String> = passes.into_iter().collect();
    let fails: Vec<String> = fails.into_iter().collect();
    record(
        store,
        &note.project,
        &note.family,
        &note.tree,
        kind,
        note.task,
        &passes,
        &fails,
    );
    Some(Settled {
        task: note.task,
        suite: note.suite,
        step,
        tree: note.tree,
        fails,
        passed: passes.len(),
    })
}

#[allow(clippy::too_many_arguments)]
fn record(
    store: &mason_store::Store,
    project: &str,
    family: &str,
    tree: &str,
    kind: &str,
    task: u64,
    passes: &[String],
    fails: &[String],
) {
    if !fails.is_empty() {
        let _ = store.drop_test_greens(project, family, tree, kind, fails);
    }
    if !passes.is_empty() {
        let _ = store.put_test_greens(project, family, tree, kind, passes, task, now_ms());
    }
}

/// Record `passes` of `suite` on `tree` as `task`'s own, as a testing step's run of its would:
/// a batch then finds them ([`earlier_passes`]). For the entry check (#4454).
pub(crate) fn record_passes(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    task: u64,
    tree: &str,
    passes: &[String],
) {
    let family = family_hash(def, suite);
    let kind = LOCAL_STEP_KIND;
    record(&d.store, project, &family, tree, kind, task, passes, &[]);
    note_tree(&d.cfg.task_dir(task), tree, &[]);
}

/// Note in the task's directory that a testing step's run recorded passes on `tree`, and what
/// failed there.
pub(super) fn note_tree(task_dir: &Path, tree: &str, fails: &[String]) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(task_dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(task_dir.join(SEEN_FILE));
    if let Ok(mut f) = file {
        let names: Vec<&str> = fails
            .iter()
            .map(String::as_str)
            .filter(|n| !n.contains(['\t', ',', '\n']))
            .collect();
        let _ = f.write_all(format!("{tree}\t{}\n", names.join(",")).as_bytes());
    }
}

/// The trees noted for a task, newest first, each once, with every name that failed there or on a
/// later one.
fn seen(task_dir: &Path) -> Vec<(String, BTreeSet<String>)> {
    let text = std::fs::read_to_string(task_dir.join(SEEN_FILE)).unwrap_or_default();
    let mut failed = BTreeSet::new();
    let mut trees: Vec<(String, BTreeSet<String>)> = vec![];
    for line in text.lines().rev() {
        let (tree, names) = line.split_once('\t').unwrap_or((line, ""));
        failed.extend(names.split(',').filter(|n| !n.is_empty()).map(String::from));
        if trees.len() < TREES && !trees.iter().any(|(t, _)| t == tree) {
            trees.push((tree.to_string(), failed.clone()));
        }
    }
    trees
}

/// The tests each recorded run of `task` passed, by the tree it ran: from a testing step's own
/// runs and from its runs elsewhere. A name that failed there or later, or that `known` holds
/// twice, is not one.
pub(crate) fn earlier_passes(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    task: u64,
    known: &[crate::filtercheck::Known],
) -> Vec<(String, BTreeSet<String>)> {
    let trees = seen(&d.cfg.task_dir(task));
    if trees.is_empty() {
        return vec![];
    }
    let family = family_hash(def, suite);
    let mut places: std::collections::HashMap<&str, usize> = Default::default();
    for k in known {
        *places.entry(k.full.as_str()).or_default() += 1;
    }
    trees
        .into_iter()
        .filter_map(|(tree, failed)| {
            let reds = d.store.red_names(project, &family, &tree).ok()?;
            let mut names = BTreeSet::new();
            for kind in [LOCAL_STEP_KIND, GREEN_KIND] {
                names.extend(
                    d.store
                        .credited_all(project, &family, &tree, kind)
                        .unwrap_or_default(),
                );
            }
            names.retain(|n| {
                !failed.contains(n)
                    && !reds.contains(n)
                    && places.get(n.as_str()).is_none_or(|p| *p < 2)
            });
            (!names.is_empty()).then_some((tree, names))
        })
        .collect()
}

/// What a testing step of `task` need not run again on `wt`, whose tree is `tree`, from its
/// earlier runs: what passed on this very tree, and what passed on an earlier one with nothing
/// since that reaches it. The second set holds the names of the earlier trees alone.
pub(super) fn carried(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    task: u64,
    tree: &str,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut same, mut earlier) = (BTreeSet::new(), BTreeSet::new());
    if seen(&d.cfg.task_dir(task)).is_empty() {
        return (same, earlier);
    }
    let known = crate::filtercheck::universe(wt).tests;
    let pkgs = crate::group_run::packages_of(wt);
    let always = pkgs
        .as_ref()
        .map(|p| always_run(wt, p, &known))
        .unwrap_or_default();
    for (from, names) in earlier_passes(d, project, def, suite, task, &known) {
        if from == tree {
            same.extend(names);
            continue;
        }
        let Some(pkgs) = &pkgs else { continue };
        // A change to the definition or its lists is one no selection reads.
        if tree_diff(wt, &from, tree).is_none_or(|p| p.iter().any(|p| p.starts_with(".mason/"))) {
            continue;
        }
        let Ok(picked) = picked_since(def, suite, wt, &from, pkgs, &known) else {
            continue;
        };
        // Only a name the worktree holds once can be placed by the selection.
        earlier.extend(names.into_iter().filter(|n| {
            !picked.contains(n)
                && !always.contains(n)
                && known.iter().filter(|k| &k.full == n).count() == 1
        }));
    }
    earlier.retain(|n| !same.contains(n));
    (same, earlier)
}

/// The note of one run of a testing step or a `run_check`. Dropped without [`Keep::done`], it
/// settles the run from its journals, unless the daemon is shutting down.
pub(crate) struct Keep {
    d: Arc<Daemon>,
    key: Option<String>,
}

impl Keep {
    /// The run ended by itself.
    pub(crate) fn done(&mut self) {
        if let Some(key) = self.key.take() {
            drop_note(&self.d.cfg.data_dir, &key);
        }
    }
}

impl Drop for Keep {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            if !self.d.is_shutting_down() {
                settle(&self.d, &key, true);
            }
        }
    }
}

/// The note of a run about to start, or `None` when its passes are not to be kept: no line
/// parser, or a run of exit scripts that answers from caches.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open(
    d: &Arc<Daemon>,
    project: &str,
    def: &Definition,
    suite: &Suite,
    env: &[(String, String)],
    task: u64,
    tree: &str,
    head: Option<&str>,
    cwd: &Path,
    known: &[String],
    key: &str,
    prefix: bool,
) -> Option<Keep> {
    if suite.parser != mason_testing::ParserKind::Regex
        || suite.plugin_parser.is_some()
        || exit_run_leaves_none(suite, env)
    {
        return None;
    }
    let note = Note {
        key: key.to_string(),
        project: project.to_string(),
        task,
        suite: suite.name.clone(),
        pass_regex: suite.pass_regex.clone()?,
        fail_regex: suite.fail_regex.clone()?,
        credit_regex: suite.credit_regex.clone(),
        family: family_hash(def, suite),
        tree: tree.to_string(),
        head: head.map(str::to_string),
        cwd: cwd.to_path_buf(),
        known: known.to_vec(),
        hosts: if prefix {
            vec![]
        } else {
            vec![key.to_string(), mason_hostloss_id(key)]
        },
        prefix: prefix.then(|| key.to_string()),
        at_ms: now_ms(),
        daemon: std::process::id(),
    };
    open_note(&d.cfg.data_dir, &note);
    Some(Keep {
        d: d.clone(),
        key: Some(key.to_string()),
    })
}

/// A testing step's run elsewhere that was cut: it ran a snapshot of exactly `tree`, so the
/// passes in the output it did send are that tree's.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_cut_output(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suite: &Suite,
    env: &[(String, String)],
    task: u64,
    tree: &str,
    output: &str,
    known: &[String],
) {
    if suite.parser != mason_testing::ParserKind::Regex || exit_run_leaves_none(suite, env) {
        return;
    }
    let (passes, fails) = passes_in(suite, known, output);
    let family = family_hash(def, suite);
    record(
        store,
        project,
        &family,
        tree,
        LOCAL_STEP_KIND,
        task,
        &passes,
        &fails,
    );
}

/// [`settle_note`], and for a testing step what it then says of the task: the tree it recorded on,
/// and its failures, to be run first by the next round.
pub(super) fn settle(d: &Daemon, key: &str, ending: bool) {
    let data = d.cfg.data_dir.clone();
    let Some(s) = settle_note(&d.store, &data, std::process::id(), key, ending) else {
        return;
    };
    tracing::info!(
        run = %key, passed = s.passed, failed = s.fails.len(),
        "kept the results of a run that did not end"
    );
    if !s.step {
        return;
    }
    note_tree(&d.cfg.task_dir(s.task), &s.tree, &s.fails);
    add_task_reds(d, s.task, &s.suite, &s.fails);
}

/// Add `fails` to the tests `suite` was red on for `task`: the next round runs them first.
fn add_task_reds(d: &Daemon, task: u64, suite: &str, fails: &[String]) {
    if fails.is_empty() {
        return;
    }
    let mut all: BTreeSet<String> = fails.iter().cloned().collect();
    let before = d.store.task_step_reds(task).unwrap_or_default();
    all.extend(
        before
            .into_iter()
            .filter(|(s, _)| s == suite)
            .flat_map(|(_, n)| n),
    );
    let all: Vec<String> = all.into_iter().collect();
    let _ = d.store.put_task_step_red(task, suite, &all);
}

/// After a restart: record what the journals of the runs no host is running any more say.
pub fn sweep_kept_passes(d: &Daemon) {
    let dir = notes_dir(&d.cfg.data_dir);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let Some(key) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
            continue;
        };
        settle(d, key, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite() -> Suite {
        let mut s = Suite::new("cargo-workspace", "true", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED(?: <[0-9.]+s>)?$".into());
        s
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_whole_passing_lines_of_a_cut_output_count() {
        let text = "running 9 tests\ntest ok ... ok <0.1s>\ntest known ... ok <0.1s>\n\
                    test flaky ... FAILED <0.1s>\ntest flaky ... ok <0.1s>\n\
                    test slow has been running for over 60 seconds\ntest dying ... \n\
                    test half ... ok <0.1s>\ntest interleaved ... ok\n\
                    test cargo-only/s12 ... ok\ntest cut ... ok <0.";
        let (passes, fails) = passes_in(&suite(), &strs(&["known"]), text);
        assert_eq!(passes, strs(&["cargo-only/s12", "half", "ok"]));
        assert_eq!(fails, strs(&["flaky"]));
        // With no timed line at all, an untimed one is an ordinary pass.
        let (passes, _) = passes_in(&suite(), &[], "test a ... ok\ntest b ... o");
        assert_eq!(passes, strs(&["a"]));
    }

    fn sh(dir: &Path, cmd: &str) {
        let ok = std::process::Command::new("sh")
            .args(["-c", cmd])
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{cmd}");
    }

    struct Lost {
        dir: tempfile::TempDir,
        store: mason_store::Store,
        note: Note,
    }

    /// A worktree at a commit, a note of a testing step's run over it by daemon 1, and the host
    /// directory the run left when the machine went down: no exit record, no such process.
    fn lost() -> Lost {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        sh(
            &wt,
            "git init -q && echo x > f && git add f && \
             git -c user.name=t -c user.email=t@t commit -qm c",
        );
        let (head, tree) = crate::greenreuse::committed(&wt).unwrap();
        let store = mason_store::Store::open(dir.path().join("store.db")).unwrap();
        // After the file was written, as a real run's note is.
        let at_ms = now_ms() + 5;
        let note = Note {
            key: "t1r1-u-cargo-workspace".into(),
            project: "p".into(),
            task: 1,
            suite: "cargo-workspace".into(),
            pass_regex: suite().pass_regex.unwrap(),
            fail_regex: suite().fail_regex.unwrap(),
            family: "h".into(),
            tree,
            head: Some(head),
            cwd: wt,
            hosts: vec!["t1r1-u-cargo-workspace".into()],
            at_ms,
            daemon: 1,
            ..Note::default()
        };
        let host = dir.path().join("h").join(&note.key);
        std::fs::create_dir_all(&host).unwrap();
        let kv = format!(
            "id={}\nhost_pid=999999999\nchild_pid=999999999\nsock={}\nstarted_ms={}\n\
             heartbeat_ms=1000\n",
            note.key,
            host.join("sock").display(),
            note.at_ms + 1
        );
        std::fs::write(host.join("host.kv"), kv).unwrap();
        std::fs::write(
            host.join("journal"),
            "test a ... ok\ntest b ... FAILED\ntest c ... o",
        )
        .unwrap();
        open_note(dir.path(), &note);
        Lost { dir, store, note }
    }

    impl Lost {
        fn settle(&self, daemon: u32) -> Vec<String> {
            settle_note(&self.store, self.dir.path(), daemon, &self.note.key, false);
            let got = self
                .store
                .credited_all("p", "h", &self.note.tree, LOCAL_STEP_KIND)
                .unwrap();
            got.into_iter().collect()
        }
    }

    #[test]
    fn the_journal_of_a_host_lost_to_a_reboot_gives_its_passes_once() {
        let l = lost();
        assert_eq!(l.settle(2), strs(&["a"]));
        assert!(!note_path(l.dir.path(), &l.note.key).exists());
    }

    #[test]
    fn a_worktree_that_changed_under_the_run_gives_no_pass() {
        let l = lost();
        std::fs::write(l.note.cwd.join("f"), "y").unwrap();
        assert!(l.settle(1).is_empty());
    }

    #[test]
    fn after_a_restart_a_file_written_since_the_start_gives_no_pass() {
        let l = lost();
        // The same content, written again after the note: the tree cannot say what ran.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(l.note.cwd.join("f"), "x\n").unwrap();
        assert!(l.settle(2).is_empty());
    }

    #[test]
    fn a_host_started_before_the_note_is_another_runs() {
        let mut l = lost();
        drop_note(l.dir.path(), &l.note.key);
        l.note.at_ms += 60_000;
        open_note(l.dir.path(), &l.note);
        assert!(l.settle(1).is_empty());
    }

    #[test]
    fn a_name_that_failed_on_a_later_tree_is_not_one_of_an_earlier_trees_passes() {
        let dir = tempfile::tempdir().unwrap();
        note_tree(dir.path(), "t1", &[]);
        note_tree(dir.path(), "t2", &strs(&["a"]));
        let got = seen(dir.path());
        assert_eq!(got.len(), 2);
        assert!(
            got.iter().all(|(_, failed)| failed.contains("a")),
            "{got:?}"
        );
    }
}
