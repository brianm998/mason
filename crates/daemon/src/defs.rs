// SPDX-License-Identifier: GPL-3.0-or-later

//! Definitions in the daemon: loading them from the base branch, the local
//! overlay layered on top, pinning tasks to the version they started under, and
//! applying edits live. An invalid edit is refused (and reported) while the
//! current definition keeps running.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::ProjectId;
use mason_definition::builtin::BUILTIN;
use mason_definition::layers::{parse_overlay, Overlay};
use mason_definition::{parse_with, validate, Definition, Plugins};
use mason_landing::git;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Builtin,
    /// Read from `.mason/mason.toml` at this commit of the base branch.
    Project {
        commit: String,
    },
    /// The base branch's file was refused (or not read yet) at startup: the last good project
    /// definition the store pinned, which is not the built-in one.
    LastGood {
        hash: String,
    },
}

impl Origin {
    pub fn label(&self) -> String {
        match self {
            Origin::Builtin => "built-in".into(),
            Origin::Project { commit } => {
                format!("base branch at {}", &commit[..commit.len().min(10)])
            }
            Origin::LastGood { hash } => {
                format!(
                    "last good project definition {}",
                    &hash[..hash.len().min(12)]
                )
            }
        }
    }
}

#[derive(Clone)]
pub struct Current {
    pub def: Arc<Definition>,
    pub origin: Origin,
}

pub struct ProjectDefs {
    pub current: Current,
    pub overlay: Overlay,
    /// What the last look saw (base commit, overlay hash), so the watcher only
    /// reloads when something changed.
    watched: (Option<String>, String),
    /// Why the latest edit was refused, until a good one replaces it.
    pub error: Option<Vec<String>>,
}

#[derive(Default)]
pub struct Defs {
    by_project: Mutex<HashMap<ProjectId, ProjectDefs>>,
    cache: Mutex<HashMap<String, Arc<Definition>>>,
    files: Mutex<HashMap<ProjectId, (String, Arc<FileIndex>)>>,
    /// Extensions on each project's base commit.
    pub(crate) exts: Mutex<HashMap<String, (String, Arc<crate::plugins::Scan>)>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reload {
    Unchanged,
    Applied {
        hash: String,
        origin: String,
    },
    /// Something was invalid. What was valid was still applied.
    Refused(Vec<String>),
}

/// The files on the base branch, for the clarity check.
pub struct FileIndex {
    paths: HashSet<String>,
    basenames: HashSet<String>,
}

impl FileIndex {
    pub fn exists(&self, p: &str) -> bool {
        self.paths.contains(p) || (!p.contains('/') && self.basenames.contains(p))
    }
}

fn builtin() -> Arc<Definition> {
    // Parsed once: the text is compiled in, and every reader gets the same immutable value.
    static BUILTIN: std::sync::OnceLock<Arc<Definition>> = std::sync::OnceLock::new();
    BUILTIN
        .get_or_init(|| Arc::new(mason_definition::builtin::builtin()))
        .clone()
}

/// What a project runs on until its base branch's definition is read: the last good one the
/// store pinned, labelled as such, or the built-in one when there is none (or the pinned one is
/// the built-in text itself).
fn startup_fallback(stored: Option<Arc<Definition>>) -> (Arc<Definition>, Origin) {
    match stored {
        Some(def) if def.hash != builtin().hash => {
            let hash = def.hash.clone();
            (def, Origin::LastGood { hash })
        }
        _ => (builtin(), Origin::Builtin),
    }
}

fn describe(what: &str, problems: &[mason_definition::Problem]) -> Vec<String> {
    problems.iter().map(|p| format!("{what}: {p}")).collect()
}

/// Parse and validate the text of a definition: the step `read_definition` runs on what it read,
/// with no git and no daemon state. The errors name `what` and carry the parser's line.
pub(crate) fn check_text(
    text: &str,
    caps: &mason_definition::Capabilities,
    what: &str,
) -> Result<Definition, Vec<String>> {
    let def =
        parse_with(text, Plugins::Named(&caps.plugin_names())).map_err(|e| describe(what, &e))?;
    let problems = validate(&def, caps);
    if !problems.is_empty() {
        return Err(describe(what, &problems));
    }
    Ok(def)
}

impl Daemon {
    /// Validate `.mason/mason.toml` text read from somewhere other than the base branch (a
    /// task's branch, an assembled batch tree) the way a reload of the base would.
    pub(crate) fn check_definition_text(
        &self,
        p: &ProjectCfg,
        text: &str,
        what: &str,
    ) -> Result<(), Vec<String>> {
        check_text(text, &self.caps_for(p), what).map(|_| ())
    }

    /// Read the definition from the project's base branch: `.mason/mason.toml`
    /// there, or the built-in one if the project has none. Errors say what is wrong.
    fn read_definition(&self, p: &ProjectCfg) -> Result<(Current, Option<String>), Vec<String>> {
        let base_ref = p.base_ref();
        let path = format!("{base_ref}:.mason/mason.toml");
        // Only "there is no such base" or "the base has no such file" mean the built-in
        // definition. A git call that failed says nothing about the project, so it must not
        // swap its pipeline: report it and let the one in force stay.
        let sha = match git::run(
            &p.path,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{base_ref}^{{commit}}"),
            ],
        ) {
            Ok(s) => Some(s.trim().to_string()),
            Err(e) if e.code == Some(1) && !e.timed_out => None,
            Err(e) => return Err(vec![format!("cannot read {base_ref}: {e}")]),
        };
        let (text, origin) = match &sha {
            Some(sha) => {
                let listed = git::run(&p.path, &["ls-tree", sha, "--", ".mason/mason.toml"])
                    .map_err(|e| vec![format!("cannot read {path}: {e}")])?;
                if listed.trim().is_empty() {
                    (BUILTIN.to_string(), Origin::Builtin)
                } else {
                    match git::run(&p.path, &["show", &path]) {
                        Ok(t) => (
                            t,
                            Origin::Project {
                                commit: sha.clone(),
                            },
                        ),
                        Err(e) => return Err(vec![format!("cannot read {path}: {e}")]),
                    }
                }
            }
            None => (BUILTIN.to_string(), Origin::Builtin),
        };
        let what = format!(".mason/mason.toml on {base_ref}");
        let caps = self.caps_for(p);
        let def = check_text(&text, &caps, &what)?;
        for w in mason_definition::validate::warnings(&def, &caps) {
            tracing::warn!(project = %p.id, "{what}: {w}");
        }
        if let (Some(sha), false) = (&sha, def.testing.impact.entries.is_empty()) {
            if let Ok(list) = git::run(&p.path, &["ls-tree", "-r", "--name-only", sha]) {
                let files: Vec<String> = list.lines().map(String::from).collect();
                for (dir, fs) in def.testing.impact.unmapped_by_dir(&files) {
                    tracing::warn!(project = %p.id, "{what}: [impact] names no suite for {} file(s) in {dir} (e.g. {}); a change to one runs every suite whole", fs.len(), fs[0]);
                }
            }
        }
        self.store
            .put_definition(&def.hash, &text, now_ms())
            .map_err(|e| vec![e.to_string()])?;
        Ok((
            Current {
                def: Arc::new(def),
                origin,
            },
            sha,
        ))
    }

    /// The overlay (or what is wrong with it) and the hash of the text read, so
    /// the watcher can tell a change from no change even when the text is bad.
    fn read_overlay(&self, p: &ProjectCfg) -> (Result<Overlay, Vec<String>>, String) {
        let text = std::fs::read_to_string(
            self.cfg
                .config_dir
                .join("projects")
                .join(format!("{}.toml", p.id)),
        )
        .unwrap_or_else(|_| p.overlay_text.clone());
        let hash = mason_definition::model::hash(&text);
        let mut o = match parse_overlay(&text) {
            Ok(o) => o,
            Err(e) => {
                return (
                    Err(describe(&format!("local overlay {}.toml", p.id), &e)),
                    hash,
                )
            }
        };
        // The older `max_test_rounds` key is a layer-3 setting on the test step.
        if let Some(n) = crate::config::parse_project(&p.id, &text)
            .ok()
            .and_then(|c| c.max_test_rounds)
        {
            o.steps
                .entry("test".into())
                .or_default()
                .entry("max_rounds".into())
                .or_insert_with(|| n.to_string());
        }
        (Ok(o), hash)
    }

    /// Load every project's definition at startup. A project whose definition
    /// is invalid starts on the last good one (or the built-in) and says why.
    pub(crate) fn load_definitions(&self) {
        for (pid, p) in &self.projects() {
            self.load_definition_of(*pid, p);
        }
    }

    /// The first reading of one project's definition (also used when a project is registered
    /// while masond runs).
    pub(crate) fn load_definition_of(&self, pid: ProjectId, p: &ProjectCfg) {
        {
            // No network here: the port is not open yet. What is already fetched is
            // read; the watcher's first pass fetches.
            let fallback = self
                .store
                .read(|c| {
                    c.query_row(
                        "SELECT value FROM meta WHERE key = ?1",
                        [format!("def:{}", p.id)],
                        |r| r.get::<_, String>(0),
                    )
                })
                .ok()
                .and_then(|h| self.pinned_def(&h));
            let (fallback, origin) = startup_fallback(fallback);
            self.defs
                .by_project
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    pid,
                    ProjectDefs {
                        current: Current {
                            def: fallback,
                            origin,
                        },
                        overlay: Overlay::default(),
                        watched: (None, String::new()),
                        error: None,
                    },
                );
            let r = self.reload_without_fetch(pid);
            if let Reload::Refused(e) = r {
                tracing::warn!(project = %p.id, problems = ?e, "the definition was refused at startup; using the last good one");
            }
        }
    }

    /// Look again at a project's definition and overlay. A valid new one is
    /// applied for tasks admitted from now on (tasks already started stay
    /// pinned); an invalid one is refused and reported while the current keeps
    /// running.
    pub fn reload_definition(&self, pid: ProjectId) -> Reload {
        if let Some(p) = self.project(pid) {
            // Someone may have landed a change: look at the remote's base, not our last view of it.
            self.fetch_project(p);
        }
        self.reload_without_fetch(pid)
    }

    fn fetch_project(&self, p: &ProjectCfg) {
        if let Some(pid) = self.project_id_by_name(&p.id) {
            if let Err(e) = self.fetch_remote(pid) {
                tracing::warn!(project = %p.id, "fetching the remote failed: {e}");
            }
        }
    }

    fn reload_without_fetch(&self, pid: ProjectId) -> Reload {
        let Some(p) = self.project(pid) else {
            return Reload::Unchanged;
        };
        let cand = self.read_definition(p);
        let ov = self.read_overlay(p);
        let mut errors: Vec<String> = vec![];
        let mut g = self
            .defs
            .by_project
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(e) = g.get_mut(&pid) else {
            return Reload::Unchanged;
        };
        let mut applied = None;
        let mut sha = e.watched.0.clone();
        match cand {
            Ok((cur, base_sha)) => {
                sha = base_sha;
                if cur.def.hash != e.current.def.hash {
                    applied = Some((cur.def.hash.clone(), cur.origin.label()));
                    let h = cur.def.hash.clone();
                    let name = p.id.clone();
                    let _ = self.store.write(move |c| {
                        c.execute(
                            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
                            [format!("def:{name}"), h],
                        )
                        .map(|_| ())
                    });
                }
                e.current = cur;
            }
            Err(es) => {
                sha = git::rev_parse(&p.path, &p.base_ref()).ok().or(sha);
                errors.extend(es);
            }
        }
        let (ov, overlay_hash) = ov;
        match ov {
            Ok(o) => {
                if o != e.overlay || overlay_hash != e.watched.1 {
                    applied =
                        applied.or_else(|| Some((e.current.def.hash.clone(), "overlay".into())));
                }
                e.overlay = o;
            }
            Err(es) => errors.extend(es),
        }
        e.watched = (sha, overlay_hash);
        if errors.is_empty() {
            e.error = None;
            match applied {
                Some((hash, origin)) => Reload::Applied { hash, origin },
                None => Reload::Unchanged,
            }
        } else {
            e.error = Some(errors.clone());
            Reload::Refused(errors)
        }
    }

    /// One look for changes: has the base branch moved, or the overlay file changed?
    /// Public for the git launch budget (s901864), which runs idle passes itself.
    pub fn watch_definitions(&self, fetch: bool) {
        for (pid, p) in &self.projects() {
            if fetch {
                self.fetch_project(p);
            }
            // Read from the ref files when they say; git only when they cannot.
            let sha = crate::file_hold::read_ref(&p.path, &p.base_ref())
                .or_else(|| git::rev_parse(&p.path, &p.base_ref()).ok());
            let text = std::fs::read_to_string(
                self.cfg
                    .config_dir
                    .join("projects")
                    .join(format!("{}.toml", p.id)),
            )
            .unwrap_or_default();
            let seen = (sha, mason_definition::model::hash(&text));
            let changed = self
                .defs
                .by_project
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(pid)
                .is_some_and(|e| e.watched != seen);
            if changed {
                if let Reload::Applied { hash, origin } = self.reload_without_fetch(*pid) {
                    tracing::info!(project = %p.id, %hash, %origin, "a new definition is in force for tasks admitted from now on");
                }
            }
        }
    }

    /// Two threads. Definitions: the watch, the fetch and admission, all of which may wait on git
    /// or the repository lock. Attention: alerts and notifications, which wait on neither, so a
    /// stuck git never silences them.
    pub(crate) fn spawn_watcher(self: &Arc<Self>) {
        let every = self.cfg.reload_interval;
        let fetch_every = self.cfg.fetch_interval;
        // The first pass fetches: startup does not.
        let mut last_fetch = std::time::Instant::now()
            .checked_sub(fetch_every)
            .unwrap_or_else(std::time::Instant::now);
        // The first pass runs at once: until it has fetched, a project's own definition may
        // not be known yet, and admission waits for it (see `admit`).
        let mut first = true;
        crate::bg::spawn_loop(self, "definition-watcher", move |weak| {
            if !std::mem::take(&mut first) {
                crate::bg::sleep(every);
            }
            let Some(d) = weak.upgrade() else {
                return false;
            };
            let fetch = last_fetch.elapsed() >= fetch_every;
            if fetch {
                last_fetch = std::time::Instant::now();
            }
            d.watch_definitions(fetch);
            d.defs_ready
                .store(true, std::sync::atomic::Ordering::SeqCst);
            // A pause that has run out lets claims go, and so does an agent CLI that is
            // there again.
            crate::agentbin::check_all(&d);
            d.admit();
            d.defs_pass_ended_ms
                .store(crate::daemon::now_ms(), std::sync::atomic::Ordering::SeqCst);
            true
        });
        let every = self.cfg.attention_interval;
        crate::bg::spawn_loop(self, "attention", move |weak| {
            crate::bg::sleep(every);
            let Some(d) = weak.upgrade() else {
                return false;
            };
            crate::attention::alert_pass(&d);
            crate::notify::tick(&d);
            true
        });
    }

    pub fn current_def(&self, pid: ProjectId) -> Arc<Definition> {
        self.defs
            .by_project
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .map_or_else(builtin, |e| e.current.def.clone())
    }

    pub fn current_origin(&self, pid: ProjectId) -> Origin {
        self.defs
            .by_project
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .map_or(Origin::Builtin, |e| e.current.origin.clone())
    }

    pub fn overlay(&self, pid: ProjectId) -> Overlay {
        self.defs
            .by_project
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .map(|e| e.overlay.clone())
            .unwrap_or_default()
    }

    /// Why the latest edit to this project's configuration was refused, if it was.
    pub fn definition_error(&self, pid: ProjectId) -> Option<Vec<String>> {
        self.defs
            .by_project
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .and_then(|e| e.error.clone())
    }

    /// Pin `task` to `cur`, the project's current definition, and record it
    /// (decision 0206). Returns whether the task was repinned: `false` when it
    /// already runs `cur`, or the event was refused (the step ended meanwhile).
    /// A step that is running keeps the definition it holds; this changes what
    /// the next step starts under.
    pub(crate) fn repin_to(
        self: &Arc<Self>,
        task: mason_core::TaskId,
        run: Option<mason_core::StepRunId>,
        cur: &Definition,
    ) -> bool {
        let Ok(w) = self.world() else { return false };
        let Some(t) = w.tasks.get(&task) else {
            return false;
        };
        let Some(old) = self.pinned_def(&t.def) else {
            return false;
        };
        if old.hash == cur.hash && t.def == cur.hash {
            return false;
        }
        let kind = mason_core::EventKind::Repinned {
            task,
            from: old.hash.clone(),
            to: cur.hash.clone(),
            changed: def_changes(&old, cur),
        };
        match run {
            Some(r) => self.emit_for_run(task, r, kind),
            None => self.emit(kind).is_ok(),
        }
    }

    /// The definition a task is pinned to. An empty hash is a task from before
    /// definitions existed: it ran the built-in graph.
    pub fn pinned_def(&self, hash: &str) -> Option<Arc<Definition>> {
        if hash.is_empty() {
            return Some(builtin());
        }
        if let Some(d) = self
            .defs
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(hash)
        {
            return Some(d.clone());
        }
        let text = self.store.definition(hash).ok().flatten()?;
        let def = Arc::new(parse_with(&text, Plugins::Any).ok()?);
        self.defs
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hash.to_string(), def.clone());
        Some(def)
    }

    /// Files on the project's base branch (cached per commit).
    pub fn file_index(&self, pid: ProjectId) -> Option<Arc<FileIndex>> {
        let p = self.project(pid)?;
        let base_ref = p.base_ref();
        let sha = git::rev_parse(&p.path, &base_ref).ok()?;
        if let Some((s, idx)) = self
            .defs
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
        {
            if *s == sha {
                return Some(idx.clone());
            }
        }
        let out = git::run(&p.path, &["ls-tree", "-r", "--name-only", &sha]).ok()?;
        let paths: HashSet<String> = out.lines().map(String::from).collect();
        let basenames = paths
            .iter()
            .filter_map(|f| f.rsplit('/').next())
            .map(String::from)
            .collect();
        let idx = Arc::new(FileIndex { paths, basenames });
        self.defs
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid, (sha, idx.clone()));
        Some(idx)
    }
}

/// Which steps and suites differ between two definitions, for the repin event.
pub(crate) fn def_changes(old: &Definition, new: &Definition) -> String {
    let mut steps: Vec<&str> = Vec::new();
    for s in &old.steps {
        if new.step(&s.name) != Some(s) {
            steps.push(&s.name);
        }
    }
    for s in &new.steps {
        if old.step(&s.name).is_none() {
            steps.push(&s.name);
        }
    }
    let mut suites: Vec<&str> = Vec::new();
    for s in &old.testing.suites {
        if new.testing.suite(&s.name) != Some(s) {
            suites.push(&s.name);
        }
    }
    for s in &new.testing.suites {
        if old.testing.suite(&s.name).is_none() {
            suites.push(&s.name);
        }
    }
    let mut parts = Vec::new();
    if !steps.is_empty() {
        parts.push(format!("steps: {}", steps.join(", ")));
    }
    if !suites.is_empty() {
        parts.push(format!("suites: {}", suites.join(", ")));
    }
    if parts.is_empty() {
        parts.push("other settings".into());
    }
    parts.join("; ")
}

/// Did suite `name`, as step `step` uses it, change between two definitions? Its table differs
/// (added and removed count), or how the step selects it does ([`suite_use_changed`]).
pub(crate) fn suite_changed(old: &Definition, new: &Definition, step: &str, name: &str) -> bool {
    old.testing.suite(name) != new.testing.suite(name) || suite_use_changed(old, new, step, name)
}

/// Does only one of the two definitions list suite `name` in the `suites` of step `step`, or do
/// the `[impact]` globs that name it differ?
pub(crate) fn suite_use_changed(
    old: &Definition,
    new: &Definition,
    step: &str,
    name: &str,
) -> bool {
    let listed = |d: &Definition| {
        d.step(step)
            .is_some_and(|s| s.suites.iter().any(|x| x == name))
    };
    fn globs<'a>(entries: &'a [(String, Vec<String>)], name: &str) -> BTreeSet<&'a str> {
        entries
            .iter()
            .filter(|(_, suites)| suites.iter().any(|x| x == name))
            .map(|(glob, _)| glob.as_str())
            .collect()
    }
    let (a, b) = (&old.testing.impact, &new.testing.impact);
    listed(old) != listed(new)
        || globs(&a.entries, name) != globs(&b.entries, name)
        || globs(&a.overrides, name) != globs(&b.overrides, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_definition_at_startup_keeps_the_last_good_one_and_says_so() {
        // A project definition the store pinned earlier: the built-in text with one more suite.
        let text = format!(
            "{BUILTIN}\n[suite.extra]\ncommand = \"true\"\nparser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\n"
        );
        let good = Arc::new(parse_with(&text, Plugins::Any).expect("the pinned text parses"));
        assert_ne!(good.hash, builtin().hash);

        // Refused at startup: the last good one stays in force and the label says what it is.
        let (def, origin) = startup_fallback(Some(good.clone()));
        assert_eq!(def.hash, good.hash);
        assert_eq!(
            origin,
            Origin::LastGood {
                hash: good.hash.clone()
            }
        );
        let label = origin.label();
        assert!(label.contains("last good"), "{label}");
        assert!(!label.contains("built-in"), "{label}");

        // Nothing pinned, or the built-in itself pinned: the built-in, labelled as such.
        let (def, origin) = startup_fallback(None);
        assert_eq!(
            (def.hash.clone(), origin.label()),
            (builtin().hash.clone(), "built-in".into())
        );
        let (_, origin) = startup_fallback(Some(builtin()));
        assert_eq!(origin, Origin::Builtin);
    }
}
