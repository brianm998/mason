// SPDX-License-Identifier: GPL-3.0-or-later

//! Holding back a queued task while a task in testing, review or landing changes the same
//! files (s398). Two tasks on one file mean one redoes its merge, so the later one starts after
//! the earlier lands. The decision is pure; `Daemon::file_hold` gathers the facts.

use crate::daemon::Daemon;
use mason_core::{Priority, State, Task, TaskId};
use mason_engine::World;
use std::time::{Duration, Instant};

/// The files a task body names: words with a `/` whose last part has an extension, with any
/// trailing `:line` and punctuation dropped.
pub fn paths_in_body(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in body.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ',' | ';' | '*'
            )
    }) {
        let w = w.trim_end_matches(['.', ':']);
        let w = match w.rsplit_once(':') {
            Some((a, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => a,
            _ => w,
        };
        let w = w.trim_start_matches("./");
        let last = w.rsplit('/').next().unwrap_or("");
        let ok = w.contains('/')
            && !w.contains("://")
            && !w.starts_with('/')
            && !w.contains("..")
            && last.rsplit_once('.').is_some_and(|(stem, ext)| {
                !stem.is_empty()
                    && !ext.is_empty()
                    && ext.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if ok && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// The name of a heading line: `**Name**`, `**Name:**` or `**Name**:` at the start of the
/// line, lower-cased. `None` for any other line.
fn heading_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("**")?;
    let (name, _) = rest.split_once("**")?;
    Some(name.trim().trim_end_matches(':').trim().to_lowercase())
}

/// The part of a task body that says what the task changes: the **Change**, **Tests** and
/// **Exit test** sections (a heading is `**Name**`, `**Name:**` or `**Name**:`). The problem
/// paragraph, **Cause**, **Coordinate**, **Trust** and the rest only mention files. A body with
/// none of those headings keeps the whole text minus the **Trust** section and the standard
/// footer and whatever follows it (s1163, s2468).
fn changing_text(body: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines() {
        if line.starts_with("How to work in this repository") {
            break;
        }
        lines.push(line);
    }
    let kept = |n: &str| matches!(n, "change" | "tests" | "exit test");
    let has_kept = lines
        .iter()
        .any(|l| heading_name(l).is_some_and(|n| kept(&n)));
    let mut out = String::new();
    let mut keep = !has_kept;
    for line in lines {
        if let Some(n) = heading_name(line) {
            keep = if has_kept { kept(&n) } else { n != "trust" };
        }
        if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The files a queued task names: its plan's, or, with none and `explored`, those its body
/// says it changes.
fn named_files(plan_json: Option<&str>, body: &str, explored: bool) -> Vec<String> {
    let mine = plan_json.map(plan_files).unwrap_or_default();
    if mine.is_empty() && explored {
        paths_in_body(&changing_text(body))
    } else {
        mine
    }
}

/// The files a plan lists (`files`, strings), as written by the explorer.
pub fn plan_files(plan_json: &str) -> Vec<String> {
    let v: serde_json::Value = serde_json::from_str(plan_json).unwrap_or_default();
    v.get("files")
        .and_then(|f| f.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .flat_map(paths_in_body)
                .collect()
        })
        .unwrap_or_default()
}

/// The first in-flight task that changes a file `mine` names, and the file. Files matching an
/// `ignore` glob never count. `held_for` is how long this task has been held; at `limit_secs`
/// the hold ends (0 turns holding off).
pub fn decide(
    mine: &[String],
    in_flight: &[(TaskId, Vec<String>)],
    ignore: &[String],
    held_for: Duration,
    limit_secs: u64,
) -> Option<(TaskId, String)> {
    if limit_secs == 0 || held_for >= Duration::from_secs(limit_secs) {
        return None;
    }
    let ignored = |f: &str| ignore.iter().any(|g| crate::protect::glob(g, f));
    for (id, theirs) in in_flight {
        for f in mine {
            if !ignored(f) && theirs.iter().any(|t| t == f) {
                return Some((*id, f.clone()));
            }
        }
    }
    None
}

/// How long the files of an in-flight task's branch are kept before git is asked again. The
/// answer is asked once for every queued task, by admission and by the header of every monitor
/// view; on 2026-12-06, with about 70 tasks queued and 12 landing, that was hundreds of
/// `git diff` runs for one view, under a lock every other view waited for, and the monitor
/// could not connect. A hold that starts or ends a few seconds late changes nothing.
pub const BRANCH_FILES_FOR: Duration = Duration::from_secs(5);

/// Whether a reading taken `age` ago still stands.
pub fn fresh(age: Duration) -> bool {
    age < BRANCH_FILES_FOR
}

/// A kept file list: when it was read, the (branch, base) commits it was read at when the refs
/// could be read without git, and the files.
pub type BranchFiles = (Instant, Option<(String, String)>, Vec<String>);

/// The commit a ref names, read from the ref files without starting a process: the loose file,
/// else `packed-refs`. `None` when it cannot be read this way (the caller asks git).
pub fn read_ref(repo: &std::path::Path, name: &str) -> Option<String> {
    let git = repo.join(".git");
    if !git.is_dir() {
        return None;
    }
    let full: Vec<String> = if name.starts_with("refs/") {
        vec![name.to_string()]
    } else {
        vec![format!("refs/heads/{name}"), format!("refs/remotes/{name}")]
    };
    for f in &full {
        if let Ok(t) = std::fs::read_to_string(git.join(f)) {
            let t = t.trim();
            if t.len() >= 40 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(t.to_string());
            }
            return None; // symbolic or odd: let git say
        }
    }
    let packed = PACKED.get(&git.join("packed-refs"), parse_packed)?;
    full.iter().find_map(|f| packed.get(f).cloned())
}

/// The parsed `packed-refs` of each repo, kept until the file is replaced. A loose ref that is
/// missing (most remote-tracking ones, after a gc) used to cost a read and a line scan of the
/// 72 KB file for every question; one pass asks hundreds. Git rewrites the file by renaming a
/// new one into place, so a change always shows as a new inode or time (see
/// [`crate::statcache`]); loose refs are still read first, every time.
static PACKED: std::sync::LazyLock<
    crate::statcache::StatCache<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(crate::statcache::StatCache::new);

/// Name to commit for each line of a `packed-refs` text; comment and peeled (`^`) lines are
/// skipped. The first line of a name wins, as the scan it replaces did.
fn parse_packed(path: &std::path::Path) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    for l in text.lines() {
        if l.starts_with(['#', '^']) {
            continue;
        }
        if let Some((sha, r)) = l.split_once(' ') {
            out.entry(r.to_string()).or_insert_with(|| sha.to_string());
        }
    }
    out
}

/// The in-flight tasks of a project and the files each changes.
pub type InFlight = Vec<(TaskId, Vec<String>)>;

/// [`InFlight`] by project, for one pass over many queued tasks.
#[derive(Default)]
pub struct InFlightCache(
    std::cell::RefCell<std::collections::HashMap<mason_core::ProjectId, std::rc::Rc<InFlight>>>,
);

impl InFlightCache {
    fn get(
        &self,
        project: mason_core::ProjectId,
        make: impl FnOnce() -> InFlight,
    ) -> std::rc::Rc<InFlight> {
        if let Some(v) = self.0.borrow().get(&project) {
            return v.clone();
        }
        let v = std::rc::Rc::new(make());
        self.0.borrow_mut().insert(project, v.clone());
        v
    }
}

impl Daemon {
    /// The files task `other`'s branch changes against the base (`git diff --name-only`). Kept
    /// by the branch's and the base's head commits, read from the ref files, so a list changes
    /// only when one of them moves and a pass with nothing new starts no git. When the refs
    /// cannot be read that way it falls back to [`BRANCH_FILES_FOR`]. `None` when git cannot
    /// say; that is not kept.
    pub(crate) fn branch_files_of(
        &self,
        p: &crate::config::ProjectCfg,
        other: TaskId,
    ) -> Option<Vec<String>> {
        let lock = || self.branch_files.lock().unwrap_or_else(|e| e.into_inner());
        let heads = read_ref(&p.path, &p.branch(other.0)).zip(read_ref(&p.path, &p.base_ref()));
        if let Some((at, kept, files)) = lock().get(&other) {
            let same = match (&heads, kept) {
                (Some(h), Some(k)) => h == k,
                (None, None) => fresh(at.elapsed()),
                _ => false,
            };
            if same {
                return Some(files.clone());
            }
        }
        let range = format!("{}...{}", p.base_ref(), p.branch(other.0));
        let out = mason_landing::git::run(&p.path, &["diff", "--name-only", &range]).ok()?;
        let files: Vec<String> = out.lines().map(String::from).collect();
        let mut g = lock();
        // Entries of tasks that left the in-flight states are dropped by the next prune.
        if g.len() > 512 {
            g.retain(|_, (at, h, _)| h.is_some() || fresh(at.elapsed()));
        }
        g.insert(other, (Instant::now(), heads, files.clone()));
        Some(files)
    }

    /// The files each in-flight (testing, review, landing) task of project `p` changes.
    pub(crate) fn in_flight_files(
        &self,
        w: &World,
        project: mason_core::ProjectId,
        p: &crate::config::ProjectCfg,
    ) -> InFlight {
        w.tasks
            .values()
            .filter(|o| {
                o.project == project
                    && matches!(o.state, State::Testing | State::Review | State::Landing)
            })
            .filter_map(|o| Some((o.id, self.branch_files_of(p, o.id)?)))
            .collect()
    }

    /// Is this queued task held for a task that changes a file it names? The other task and the
    /// file. Never for an urgent task, and never longer than the project's `hold_back_secs`.
    pub fn file_hold(&self, w: &World, t: &Task) -> Option<(TaskId, String)> {
        self.file_hold_with(w, t, &InFlightCache::default())
    }

    /// [`Self::file_hold`], with the in-flight tasks' files taken through `cache`: a loop over
    /// many queued tasks shares one, so each project's branch files are looked up once, and not
    /// once per queued task. The answer is the same.
    pub fn file_hold_with(
        &self,
        w: &World,
        t: &Task,
        cache: &InFlightCache,
    ) -> Option<(TaskId, String)> {
        if t.state != State::Queued
            || t.priority == Priority::Urgent
            || crate::redfix::is_red_fix(t)
        {
            return None;
        }
        let p = self.project(t.project)?;
        if p.hold_back_secs == 0 {
            return None;
        }
        let ignored = |f: &str| {
            p.hold_back_ignore
                .iter()
                .any(|g| crate::protect::glob(g, f))
        };
        let plan = std::fs::read_to_string(self.task_dir(t.id).join("plan.json")).ok();
        let mut mine = named_files(plan.as_deref(), &t.body, t.explored_counts());
        mine.retain(|f| !ignored(f));
        if mine.is_empty() {
            return None;
        }
        // Only a task naming files asks for the branch files; the task itself is queued, so it
        // is never among them.
        let in_flight = cache.get(t.project, || self.in_flight_files(w, t.project, p));
        // Check for an overlap first, so the clock starts only when a hold would apply.
        decide(
            &mine,
            &in_flight,
            &p.hold_back_ignore,
            Duration::ZERO,
            u64::MAX,
        )?;
        let since = *self
            .file_held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(t.id)
            .or_insert_with(Instant::now);
        decide(
            &mine,
            &in_flight,
            &p.hold_back_ignore,
            since.elapsed(),
            p.hold_back_secs,
        )
    }
}

/// A span of seconds as "2 h", "1 h 12 min", "35 min" or "under a minute".
fn span_text(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The sentence for the check-queue hold (s256).
pub fn check_hold_sentence(n: usize, limit: u32) -> String {
    format!("Held: {n} checks are waiting (limit {limit})")
}

/// The sentence for a file hold: who, which file, and when it lapses by itself.
pub fn file_hold_sentence(
    other: TaskId,
    file: &str,
    limit_secs: u64,
    left: Option<Duration>,
) -> String {
    let lapse = match left {
        Some(l) => format!(
            "held up to {}, ends by itself in {}",
            span_text(limit_secs),
            span_text(l.as_secs())
        ),
        None => format!("held up to {}", span_text(limit_secs)),
    };
    format!("Waits for #{}: both change {file} ({lapse})", other.0)
}

impl Daemon {
    /// Why a queued task that waits for a slot is not starting, when it is one of the holds
    /// (the check-queue hold, s256, or the file hold, s398). One sentence for the CLI and every
    /// monitor; `None` when no hold applies, so the task really waits for an LLM session.
    pub fn queued_wait_text(&self, w: &World, t: &Task) -> Option<String> {
        self.queued_wait(w, t).map(|(text, _)| text)
    }

    /// [`Self::queued_wait_text`] through a build's [`crate::selfguard::NightlyCache`].
    pub fn queued_wait_text_in(
        &self,
        w: &World,
        t: &Task,
        nightly: Option<&crate::selfguard::NightlyCache>,
    ) -> Option<String> {
        self.queued_wait_in(w, t, nightly).map(|(text, _)| text)
    }

    /// [`Self::queued_wait_text`], with the task the file hold holds it for when that sentence
    /// is the one shown (#2253): the task graph draws the edge from the same answer, so the
    /// arrow and the words never disagree, and `file_hold` is asked once.
    pub fn queued_wait(&self, w: &World, t: &Task) -> Option<(String, Option<TaskId>)> {
        self.queued_wait_in(w, t, None)
    }

    /// [`Self::queued_wait`], with the nightly hold's store reads taken through `nightly` (one
    /// view build shares one, so each project is read once).
    pub fn queued_wait_in(
        &self,
        w: &World,
        t: &Task,
        nightly: Option<&crate::selfguard::NightlyCache>,
    ) -> Option<(String, Option<TaskId>)> {
        use mason_core::{Activity, WaitReason};
        if t.state != State::Queued || !matches!(t.activity, Activity::Waiting(WaitReason::Slot)) {
            return None;
        }
        if let Some(why) = crate::agentbin::why(self, t.project)
            .filter(|_| crate::agentbin::holds_claims(self, t.project))
        {
            return Some((crate::agentbin::wait_sentence(&why), None));
        }
        if let Some(p) = crate::redlane::hold_for(self, w, t, crate::daemon::now_ms()) {
            return Some((crate::redlane::sentence(&p), None));
        }
        if let Some(why) =
            crate::selfguard::nightly_hold_in(self, t, crate::daemon::now_ms(), nightly)
        {
            return Some((why, None));
        }
        if let Some((n, limit)) = self.check_hold(w, t) {
            return Some((check_hold_sentence(n, limit), None));
        }
        if let Some(cap) = self.in_flight_hold_for(w, t) {
            return Some((crate::inflight::sentence(cap), None));
        }
        // No account the provider proxy may use is free, held or unpaced (task 1641).
        // Accounts that are only full keep the plain "waiting for a session" text.
        if let crate::proxy::Choice::Wait { skipped } = self.proxy_choice(w, t) {
            if skipped.iter().any(|(_, why)| !why.starts_with("full")) {
                return Some((crate::proxy::wait_sentence(&skipped), None));
            }
        }
        let Some((other, file)) = self.file_hold(w, t) else {
            // Nothing holds it: say why it is not held by the cap (#2978).
            return self
                .admitted_past_cap(w, t)
                .then(|| (crate::inflight::FREEZE_ADMIT.to_string(), None));
        };
        let limit = self.project(t.project).map_or(0, |p| p.hold_back_secs);
        let left = self
            .file_held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&t.id)
            .map(|s| Duration::from_secs(limit).saturating_sub(s.elapsed()));
        Some((file_hold_sentence(other, &file, limit, left), Some(other)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branchs_files_are_read_again_only_after_a_few_seconds() {
        assert!(fresh(Duration::ZERO));
        assert!(fresh(BRANCH_FILES_FOR - Duration::from_millis(1)));
        assert!(!fresh(BRANCH_FILES_FOR));
        assert!(!fresh(Duration::from_secs(3600)));
    }

    #[test]
    fn a_ref_is_read_from_its_loose_file_or_packed_refs_without_git() {
        let dir = std::env::temp_dir().join(format!("fh-ref-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let git = dir.join(".git");
        std::fs::create_dir_all(git.join("refs/heads/mason/x")).unwrap();
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        std::fs::write(git.join("refs/heads/mason/x/t1"), format!("{a}\n")).unwrap();
        std::fs::write(
            git.join("packed-refs"),
            format!("# pack\n{b} refs/remotes/origin/develop\n"),
        )
        .unwrap();
        assert_eq!(read_ref(&dir, "mason/x/t1"), Some(a));
        assert_eq!(read_ref(&dir, "origin/develop"), Some(b));
        assert_eq!(read_ref(&dir, "nope"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rewritten_packed_refs_is_read_again_even_at_the_same_size() {
        let dir = std::env::temp_dir().join(format!("fh-packed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let git = dir.join(".git");
        std::fs::create_dir_all(&git).unwrap();
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let write = |sha: &str| {
            // As git does: a new file renamed over the old one, so a new inode.
            let tmp = git.join("packed-refs.lock");
            std::fs::write(
                &tmp,
                format!("# pack\n{sha} refs/remotes/origin/develop\n^{a}\n"),
            )
            .unwrap();
            std::fs::rename(&tmp, git.join("packed-refs")).unwrap();
        };
        write(&a);
        assert_eq!(read_ref(&dir, "origin/develop"), Some(a.clone()));
        write(&b);
        assert_eq!(read_ref(&dir, "origin/develop"), Some(b.clone()));
        // A loose ref still wins over the packed one.
        std::fs::create_dir_all(git.join("refs/remotes/origin")).unwrap();
        std::fs::write(git.join("refs/remotes/origin/develop"), format!("{a}\n")).unwrap();
        assert_eq!(read_ref(&dir, "origin/develop"), Some(a));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn packed_refs_parse_skips_comments_and_peeled_lines() {
        let dir = std::env::temp_dir().join(format!("fh-parse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("packed-refs");
        std::fs::write(
            &f,
            "# pack-refs\n1111 refs/heads/x\n^2222\n3333 refs/heads/x\n",
        )
        .unwrap();
        let m = parse_packed(&f);
        assert_eq!(m.len(), 1);
        assert_eq!(m["refs/heads/x"], "1111", "the first line of a name wins");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn the_file_hold_sentence_names_task_file_and_lapse() {
        let t = file_hold_sentence(
            TaskId(1045),
            "crates/daemon/src/jobs.rs",
            7200,
            Some(Duration::from_secs(4320)),
        );
        assert_eq!(
            t,
            "Waits for #1045: both change crates/daemon/src/jobs.rs (held up to 2 h, ends by itself in 1 h 12 min)"
        );
        assert!(!t.contains("LLM"));
    }

    #[test]
    fn the_check_hold_sentence_gives_count_and_limit() {
        let t = check_hold_sentence(7, 4);
        assert_eq!(t, "Held: 7 checks are waiting (limit 4)");
        assert!(!t.contains("LLM"));
    }

    #[test]
    fn a_file_hold_sentence_without_a_start_still_gives_the_limit() {
        let t = file_hold_sentence(TaskId(3), "a/b.rs", 1800, None);
        assert_eq!(t, "Waits for #3: both change a/b.rs (held up to 30 min)");
    }

    #[test]
    fn a_body_names_its_files() {
        let b = "Fix `crates/daemon/src/daemon.rs:884` and (gui/starTests/starTests.swift).\nSee https://x.io/a/b.html.";
        assert_eq!(
            paths_in_body(b),
            s(&[
                "crates/daemon/src/daemon.rs",
                "gui/starTests/starTests.swift"
            ])
        );
        assert_eq!(
            plan_files(r#"{"files":["a/b.rs (new)","c/d.rs"]}"#),
            s(&["a/b.rs", "c/d.rs"])
        );
    }

    #[test]
    fn a_task_on_a_file_in_flight_waits_and_one_on_other_files_does_not() {
        let fl = vec![(TaskId(7), s(&["a/x.rs", "b/y.rs"]))];
        let d = |mine: &[&str]| decide(&s(mine), &fl, &[], Duration::ZERO, 7200);
        assert_eq!(d(&["c/z.rs", "b/y.rs"]), Some((TaskId(7), "b/y.rs".into())));
        assert_eq!(d(&["c/z.rs"]), None);
        // Once that task has landed it is no longer in flight.
        assert_eq!(
            decide(&s(&["b/y.rs"]), &[], &[], Duration::ZERO, 7200),
            None
        );
    }

    const FOOTER: &str = "How to work in this repository (the same as every earlier stage):\n\
        - Write a record in docs/decisions/0001-x.md; see docs/self-hosting.md.\n\
        - `bash scripts/run-exit-scripts.sh` and scripts/check-pure.sh must pass.\n";

    #[test]
    fn the_footer_names_no_files() {
        let b = format!("**Change**\nEdit `crates/a/x.rs`.\n\n{FOOTER}");
        assert_eq!(named_files(None, &b, true), s(&["crates/a/x.rs"]));
    }

    #[test]
    fn the_trust_section_names_no_files() {
        let b = "**Cause**\n`crates/a/cause.rs:3` is wrong.\n\n\
                 **Trust**\n`crates/daemon/src/protect.rs:46` lists it.\n\n\
                 Nor `crates/daemon/src/other.rs`.\n\n\
                 **Change**\nEdit crates/a/change.rs.\n";
        // The Cause section only mentions files (s2468).
        assert_eq!(named_files(None, b, true), s(&["crates/a/change.rs"]));
        // The heading and its text may share a line, and a heading may carry a note.
        let b = "**Trust** crates/daemon/src/protect.rs is untouched.\n\
                 **After landing (owner)**\nEdit docs/a.md.\n";
        assert_eq!(named_files(None, b, true), s(&["docs/a.md"]));
    }

    #[test]
    fn only_change_tests_and_exit_test_count() {
        for trust in ["**Trust:**", "**Trust**:", "**trust:**", "**Trust**"] {
            let b = format!(
                "Problem in p/q.rs.\n\n**Cause:** a/x.rs:3\n\n**Change:** edit b/y.rs.\n\n\
                 **Coordinate:** c/z.rs\n\n{trust} a/x.rs is fine.\n\n\
                 **Tests:** t/one.rs\n\n**Exit test:** scripts/exit/s1.sh\n\n\
                 How to work in this repository\n- d/e.rs\n"
            );
            assert_eq!(
                named_files(None, &b, true),
                s(&["b/y.rs", "t/one.rs", "scripts/exit/s1.sh"]),
                "{trust}"
            );
        }
    }

    #[test]
    fn no_recognised_headings_keeps_the_body_minus_trust() {
        let b = "Edit a/b.rs.\n\n**Trust:** protect/p.rs is untouched.\n\n**Other** c/d.rs\n";
        assert_eq!(named_files(None, b, true), s(&["a/b.rs", "c/d.rs"]));
    }

    #[test]
    fn a_plan_is_read_whole_and_an_unexplored_body_is_not_read() {
        let plan = r#"{"files":["docs/self-hosting.md"]}"#;
        assert_eq!(
            named_files(Some(plan), "Edit a/b.rs.", true),
            s(&["docs/self-hosting.md"])
        );
        assert!(named_files(None, "Edit a/b.rs.", false).is_empty());
    }

    #[test]
    fn a_footer_overlap_does_not_hold_and_a_changed_file_still_does() {
        let fl = vec![(
            TaskId(7),
            s(&[
                "docs/self-hosting.md",
                "scripts/run-exit-scripts.sh",
                "crates/a/x.rs",
            ]),
        )];
        let d = |change: &str| {
            let b = format!("**Change**\nEdit {change}.\n\n{FOOTER}");
            decide(&named_files(None, &b, true), &fl, &[], Duration::ZERO, 7200)
        };
        assert_eq!(d("crates/b/y.rs"), None);
        assert_eq!(
            d("crates/a/x.rs"),
            Some((TaskId(7), "crates/a/x.rs".into()))
        );
    }

    #[test]
    fn the_hold_ends_after_the_limit_and_ignored_files_never_hold() {
        let fl = vec![(TaskId(7), s(&["a/x.rs"]))];
        let mine = s(&["a/x.rs"]);
        assert!(decide(&mine, &fl, &[], Duration::from_secs(7199), 7200).is_some());
        assert!(decide(&mine, &fl, &[], Duration::from_secs(7200), 7200).is_none());
        assert!(decide(&mine, &fl, &[], Duration::ZERO, 0).is_none());
        assert!(decide(&mine, &fl, &s(&["a/*.rs"]), Duration::ZERO, 7200).is_none());
    }
}
