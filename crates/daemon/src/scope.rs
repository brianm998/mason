// SPDX-License-Identifier: GPL-3.0-or-later

//! Which cargo packages a change touches (s210).
//!
//! While a task is developed, `run_check` can run only the packages the worktree's diff
//! touches, plus the workspace packages that depend on them (their tests can break too).
//! `cargo metadata` gives the packages and their path dependencies. A path that belongs to no
//! package (the root `Cargo.toml`, the toolchain file) means anything may be affected, and so
//! does a change nobody can place: then there is no list and the full command runs. Docs and
//! markdown are placed nowhere on purpose; a change made only of them has no packages either.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

/// The packages for the changed `paths` (relative to the worktree), as sorted names. `None`
/// when no list can be given: no cargo, no workspace, no package touched, or a path outside
/// every package that may matter.
pub fn changed_packages(wt: &Path, paths: &[String]) -> Option<Vec<String>> {
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ])
        .current_dir(wt)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let meta: Value = serde_json::from_slice(&out.stdout).ok()?;
    let root = std::fs::canonicalize(wt).ok()?;
    select(&meta, &root, paths)
}

fn ignorable(path: &str) -> bool {
    path.starts_with("docs/") || path.ends_with(".md")
}

/// The pure part: `meta` is `cargo metadata --no-deps` output and `root` the worktree.
pub fn select(meta: &Value, root: &Path, paths: &[String]) -> Option<Vec<String>> {
    struct Pkg {
        name: String,
        dir: String,
        deps: Vec<String>,
    }
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut pkgs: Vec<Pkg> = vec![];
    for p in meta["packages"].as_array()? {
        if !members.is_empty() && !members.contains(p["id"].as_str().unwrap_or_default()) {
            continue;
        }
        let manifest = Path::new(p["manifest_path"].as_str()?);
        let dir = manifest.parent()?.strip_prefix(root).ok()?;
        pkgs.push(Pkg {
            name: p["name"].as_str()?.to_string(),
            dir: dir.to_string_lossy().trim_matches('/').to_string(),
            deps: p["dependencies"]
                .as_array()
                .map(|d| {
                    d.iter()
                        .filter(|d| d["path"].is_string())
                        .filter_map(|d| d["name"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for path in paths {
        let owner = pkgs
            .iter()
            .filter(|p| {
                p.dir.is_empty()
                    || path == &p.dir
                    || path
                        .strip_prefix(&p.dir)
                        .is_some_and(|r| r.starts_with('/'))
            })
            .max_by_key(|p| p.dir.len());
        match owner {
            // A root package owns every path; the files a real package does not own are the
            // workspace's own, which no package can answer for.
            Some(p) if !p.dir.is_empty() => {
                touched.insert(p.name.clone());
            }
            _ if ignorable(path) => {}
            _ => return None,
        }
    }
    if touched.is_empty() {
        return None;
    }
    // Close over the dependents until nothing new joins.
    loop {
        let more: Vec<String> = pkgs
            .iter()
            .filter(|p| !touched.contains(&p.name) && p.deps.iter().any(|d| touched.contains(d)))
            .map(|p| p.name.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        touched.extend(more);
    }
    Some(touched.into_iter().collect())
}

/// What a narrowed run covers: whole packages (`{packages}`), or test targets within them
/// (`{tests_for_change}`, decision 0539), each entry one `cargo test` argument group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Narrow {
    Packages(Vec<String>),
    Targets(Vec<String>),
}

impl Narrow {
    pub fn describe(&self) -> String {
        match self {
            Narrow::Packages(p) => format!("{} packages ({})", p.len(), p.join(", ")),
            Narrow::Targets(t) => format!("{} test groups ({})", t.len(), t.join("; ")),
        }
    }
}

/// The key of a command template that takes the affected test targets.
pub const TESTS_FOR_CHANGE: &str = "{tests_for_change}";

/// Whether a `dev_command` asks for test-level selection.
pub fn wants_tests(template: &str) -> bool {
    template.contains(TESTS_FOR_CHANGE)
}

/// A run's `template` with one target group. The group's cargo arguments go where the
/// placeholder is; its binary arguments (after its first ` -- `, a module filter) join the end of
/// the template's own `--` section, or start one at the end. Otherwise a template flag placed
/// after the placeholder (`--config`) would land after the group's `--`, for the test binary.
fn run_group(template: &str, g: &str, both: &dyn Fn(&str, &str) -> String) -> String {
    let Some(i) = g.find(" -- ") else {
        return both(template, g);
    };
    let (cargo, bin) = (&g[..i], g[i + 4..].trim());
    let filled = both(template, cargo);
    if bin.is_empty() {
        return filled;
    }
    // Whether the template has a `--` section after its placeholder.
    let after = template
        .rfind(TESTS_FOR_CHANGE)
        .map_or("", |k| &template[k + TESTS_FOR_CHANGE.len()..]);
    if after.contains(" -- ") {
        format!("{} {bin}", filled.trim_end())
    } else {
        format!("{} -- {bin}", filled.trim_end())
    }
}

/// What a narrowing gives: the narrowing, its notes, the deferred picks, each binary's pick, and
/// the libtest filters the pick names apart from the smoke set (#2374).
type Narrowed5 = (
    Narrow,
    Vec<String>,
    Vec<String>,
    Vec<crate::affected::BinPick>,
    Vec<String>,
    Option<Grouped>,
);

/// What a project's test groups made of a pick: what was left out, and the narrowing without the
/// names, for a runner that reads them from a file.
pub type Grouped = (crate::group_run::Filtered, Narrow);

/// A step's test groups, applied to the picked command lines before the smoke set is added.
pub type GroupFilter<'a> =
    &'a dyn Fn(&[crate::affected::Pkg], &[String]) -> crate::group_run::Filtered;

/// The packages of a plain whole-package group (`-p a`, `--package a -p b`, `--package=a`): one
/// that names packages and nothing else, no target, kind flag or filter. `None` for any other.
pub fn plain_packages(group: &str) -> Option<Vec<String>> {
    let mut out = vec![];
    let mut words = group.split_whitespace();
    while let Some(w) = words.next() {
        if w == "-p" || w == "--package" {
            out.push(words.next()?.to_string());
        } else if let Some(name) = w.strip_prefix("--package=").filter(|n| !n.is_empty()) {
            out.push(name.to_string());
        } else {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `groups` with every plain whole-package group folded into one `-p a -p b ...` group, where the
/// first of them stood (decision 2086): each cargo invocation re-resolves and relinks, so N plain
/// groups as N commands built N times what one command builds once. Groups with a target, kind
/// flag or filter stay their own.
pub fn fold_plain(groups: &[String]) -> Vec<String> {
    let plain: Vec<Vec<String>> = groups.iter().filter_map(|g| plain_packages(g)).collect();
    if plain.len() < 2 {
        return groups.to_vec();
    }
    let mut names: Vec<String> = vec![];
    for n in plain.into_iter().flatten() {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let folded = flags(&names);
    let mut out = vec![];
    let mut placed = false;
    for g in groups {
        if plain_packages(g).is_none() {
            out.push(g.clone());
        } else if !placed {
            out.push(folded.clone());
            placed = true;
        }
    }
    out
}

/// The packages the plain whole-package groups of `n` run, sorted and without repeats.
pub fn whole_packages(n: &Narrow) -> BTreeSet<String> {
    match n {
        Narrow::Packages(p) => p.iter().cloned().collect(),
        Narrow::Targets(t) => t
            .iter()
            .filter_map(|g| plain_packages(g))
            .flatten()
            .collect(),
    }
}

/// The names of the workspace's member packages, from `cargo metadata --no-deps` output.
pub fn member_names(meta: &Value) -> Option<BTreeSet<String>> {
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let names: BTreeSet<String> = meta["packages"]
        .as_array()?
        .iter()
        .filter(|p| members.contains(p["id"].as_str().unwrap_or_default()))
        .filter_map(|p| p["name"].as_str().map(String::from))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// [`member_names`] of the workspace at `wt`; `None` when cargo cannot say.
pub fn workspace_members(wt: &Path) -> Option<BTreeSet<String>> {
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ])
        .current_dir(wt)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    member_names(&serde_json::from_slice(&out.stdout).ok()?)
}

/// The word `scripts/test-shard.py` is given between the cargo commands of several groups.
pub const GROUP_SEP: &str = " +++ ";

/// A shard template split where its shard script's own cargo command starts: what comes up to and
/// including the script's ` -- ` (the shard script and what runs it), and the cargo command after
/// it. `None` when the template is not one plain call of the script (a chain after it, no script),
/// which several groups then run one after the other as separate calls.
fn shard_split(template: &str) -> Option<(&str, &str)> {
    let at = template.find("test-shard.py")?;
    let dash = at + template[at..].find(" -- ")? + 4;
    let (head, tail) = template.split_at(dash);
    let chained = ["&&", "||", ";", "|", "\n"]
        .iter()
        .any(|c| tail.contains(c));
    (!chained && tail.contains(TESTS_FOR_CHANGE)).then_some((head, tail))
}

/// `template` with its `{packages}` or `{tests_for_change}` filled in. Plain whole-package groups
/// are folded into one first ([`fold_plain`]). Several target groups become several commands,
/// one after the other: all run, and the whole passes only if each does (`build`: they are
/// chained, as a build that fails stops the rest). A template that is one call of
/// `scripts/test-shard.py` gets all the groups in that one call, with [`GROUP_SEP`] between them:
/// the script lists every group's executables and gives each shard a share of the union.
pub fn expand(template: &str, n: &Narrow, build: bool) -> String {
    let both = |s: &str, v: &str| s.replace("{packages}", v).replace(TESTS_FOR_CHANGE, v);
    // The doc-test flag with `--no-run` is an error ("can't skip running doc tests"): a build
    // does not compile doc tests, they compile when they run.
    // A test filter after `--` belongs to the run only: a build puts `--no-run` before it, and
    // the filter would otherwise reach the test binary.
    let group = |g: &str| {
        if build {
            let g = match g
                .find(" -- ")
                .or_else(|| g.strip_suffix(" --").map(|h| h.len()))
            {
                Some(i) => &g[..i],
                None => g,
            };
            g.replace(" --doc", "")
        } else {
            g.to_string()
        }
    };
    let folded;
    let n = match n {
        Narrow::Targets(t) => {
            folded = Narrow::Targets(fold_plain(t));
            &folded
        }
        p => p,
    };
    match n {
        Narrow::Packages(p) => both(template, &flags(p)),
        Narrow::Targets(t) if t.len() == 1 && !build => run_group(template, &t[0], &both),
        Narrow::Targets(t) if t.len() == 1 => both(template, &group(&t[0])),
        Narrow::Targets(t) if build => t
            .iter()
            .map(|g| format!("( {} )", both(template, &group(g))))
            .collect::<Vec<_>>()
            .join(" && "),
        Narrow::Targets(t) if t.len() > 1 && shard_split(template).is_some() => {
            // One call of the shard script for all the groups (decision 2924).
            let (head, tail) = shard_split(template).expect("checked");
            let groups: Vec<String> = t.iter().map(|g| run_group(tail, g, &both)).collect();
            format!("{head}{}", groups.join(GROUP_SEP))
        }
        Narrow::Targets(t) => {
            // Not `mason_rc`: `with_cargo_only` (suites.rs) keeps its status file in that name, and
            // this command runs inside its pipe, so a clash made every multi-group run red.
            let runs: String = t
                .iter()
                .map(|g| {
                    format!(
                        "( {} ) || mason_narrow_rc=1; ",
                        run_group(template, g, &both)
                    )
                })
                .collect();
            format!("mason_narrow_rc=0; {runs}[ $mason_narrow_rc -eq 0 ]")
        }
    }
}

/// The narrowing for a change. With `tests`, the affected test targets (plus the smoke set when
/// `smoke`, from `.mason/smoke-tests.txt`, and the regression set when `regression`, from
/// `.mason/regression-tests.txt`); otherwise the touched packages. `named` is the text
/// of the suite's commands: a changed path it names can affect every target. `Err` carries why
/// everything runs: no cargo, a path that reaches every target (#652), or nothing to run.
pub fn narrow_for(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    regression: bool,
    named: &str,
) -> Result<Narrow, String> {
    narrow_with_old(
        wt, paths, tests, smoke, regression, named, None, false, None, None, None,
    )
    .map(|(n, _, _, _, _, _)| n)
}

/// [`narrow_for`] for a task's own checks and test step: the finer selection of
/// [`crate::affected::select_with`]. The landing batch uses [`narrow_for`].
pub fn narrow_for_fine(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
) -> Result<Narrow, String> {
    narrow_noted_fine(wt, paths, tests, smoke, named).map(|(n, _)| n)
}

/// [`narrow_for`] with the notes on how each narrowed test binary's tests were picked
/// ("mason-daemon/it: 7 of 983 tests, by the coverage map of 1a2b3c4 (5 from changed
/// functions)"), the first one the sum of them all.
pub fn narrow_noted(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
) -> Result<(Narrow, Vec<String>), String> {
    narrow_budgeted(wt, paths, tests, smoke, named, None).map(|(n, notes, _)| (n, notes))
}

/// [`narrow_noted`] for a task's own checks (see [`narrow_for_fine`]).
pub fn narrow_noted_fine(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
) -> Result<(Narrow, Vec<String>), String> {
    narrow_with(wt, paths, tests, smoke, named, None, true).map(|(n, notes, _)| (n, notes))
}

/// [`narrow_noted`] with a time budget on the map's impact picks; also gives the picks the budget
/// deferred to the landing batch (`bin id/test name`, decision 1667).
pub fn narrow_budgeted(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
    budget: Option<&crate::affected::Budget>,
) -> Result<(Narrow, Vec<String>, Vec<String>), String> {
    narrow_with(wt, paths, tests, smoke, named, budget, false)
}

/// [`narrow_budgeted`], with the finer selection when `fine` (a task's checks and test step).
pub fn narrow_with(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
    budget: Option<&crate::affected::Budget>,
    fine: bool,
) -> Result<(Narrow, Vec<String>, Vec<String>), String> {
    narrow_with_old(
        wt,
        paths,
        tests,
        smoke,
        regression_on(wt, paths, smoke),
        named,
        budget,
        fine,
        None,
        None,
        None,
    )
    .map(|(n, notes, deferred, _, _, _)| (n, notes, deferred))
}

/// A narrowing, its notes, its deferred groups and the selected libtest filters.
pub type NarrowSelected = (Narrow, Vec<String>, Vec<String>, Vec<String>);

/// [`narrow_with`] that also returns the libtest filters the pick names, apart from the smoke set.
/// Empty when any picked group runs a whole target or package, since the names of what runs are
/// then not known (#2374).
pub fn narrow_with_selected(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
    budget: Option<&crate::affected::Budget>,
    fine: bool,
) -> Result<NarrowSelected, String> {
    narrow_with_old(
        wt,
        paths,
        tests,
        smoke,
        regression_on(wt, paths, smoke),
        named,
        budget,
        fine,
        None,
        None,
        None,
    )
    .map(|(n, notes, deferred, _, selected, _)| (n, notes, deferred, selected))
}

/// [`narrow_with_selected`] under a step's test groups: the third part is `Some` when `filter`
/// left something out, and the lines then are the filtered ones, the smoke set after them.
/// `always_regression` adds the regression set whatever the change touches (decision 4060).
#[allow(clippy::too_many_arguments)]
pub fn narrow_grouped(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
    budget: Option<&crate::affected::Budget>,
    fine: bool,
    filter: GroupFilter<'_>,
    always_regression: bool,
) -> Result<(NarrowSelected, Option<Grouped>), String> {
    let regression = always_regression || regression_on(wt, paths, smoke);
    narrow_with_old(
        wt,
        paths,
        tests,
        smoke,
        regression,
        named,
        budget,
        fine,
        None,
        Some(filter),
        None,
    )
    .map(|(n, notes, deferred, _, selected, grouped)| ((n, notes, deferred, selected), grouped))
}

/// [`narrow_with`] with how each test binary was decided (`mason check --explain`, the replay):
/// the narrowing and its [`crate::affected::BinPick`]s. `old_rev` names the tree the paths are
/// compared with (the merge base with `origin/develop` when `None`).
#[allow(clippy::too_many_arguments)]
pub fn narrow_explained(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
    budget: Option<&crate::affected::Budget>,
    fine: bool,
    old_rev: Option<&str>,
) -> Result<(Narrow, Vec<crate::affected::BinPick>), String> {
    narrow_with_old(
        wt,
        paths,
        tests,
        smoke,
        regression_on(wt, paths, smoke),
        named,
        budget,
        fine,
        old_rev,
        None,
        None,
    )
    .map(|(n, _, _, bins, _, _)| (n, bins))
}

/// [`narrow_noted`] with the text each path is compared with taken from `old_rev`, not from the
/// merge base with `origin/develop`: the pick of what differs between the tree `old_rev` names
/// and the worktree. The landing batch's re-check after a split (#2262) compares the remaining
/// union with the tree the red round verified.
pub fn narrow_against(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    named: &str,
    old_rev: &str,
) -> Result<(Narrow, Vec<String>), String> {
    narrow_with_old(
        wt,
        paths,
        tests,
        smoke,
        regression_on(wt, paths, smoke),
        named,
        None,
        false,
        Some(old_rev),
        None,
        None,
    )
    .map(|(n, notes, _, _, _, _)| (n, notes))
}

/// [`narrow_against`], passing over the part of the difference that `inert` names
/// ([`crate::suites::picked_since`]).
pub(crate) fn narrow_since(
    wt: &Path,
    paths: &[String],
    named: &str,
    old_rev: &str,
    inert: &crate::suites::since::Inert,
) -> Result<Narrow, String> {
    narrow_with_old(
        wt,
        paths,
        true,
        false,
        false,
        named,
        None,
        false,
        Some(old_rev),
        None,
        Some(inert),
    )
    .map(|(n, ..)| n)
}

#[allow(clippy::too_many_arguments)]
fn narrow_with_old(
    wt: &Path,
    paths: &[String],
    tests: bool,
    smoke: bool,
    regression: bool,
    named: &str,
    budget: Option<&crate::affected::Budget>,
    fine: bool,
    old_rev: Option<&str>,
    filter: Option<GroupFilter<'_>>,
    inert: Option<&crate::suites::since::Inert>,
) -> Result<Narrowed5, String> {
    if !tests {
        return changed_packages(wt, paths)
            .map(|p| (Narrow::Packages(p), vec![], vec![], vec![], vec![], None))
            .ok_or_else(|| "no packages found for your changes".to_string());
    }
    // No path left for this suite (docs and client files only) runs the smoke set alone.
    if paths.is_empty() && !smoke {
        return Err("nothing changed that it reads".to_string());
    }
    let cargo = || -> Option<_> {
        let out = std::process::Command::new("cargo")
            .args([
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--offline",
            ])
            .current_dir(wt)
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let meta: Value = serde_json::from_slice(&out.stdout).ok()?;
        let root = std::fs::canonicalize(wt).ok()?;
        let pkgs = crate::affected::packages(&meta, &root)?;
        let listed = mason_landing::git::run(wt, &["ls-files"]).ok()?;
        Some((pkgs, listed))
    };
    let Some((pkgs, listed)) = cargo() else {
        return Err("cargo metadata gave no package list".to_string());
    };
    let files: Vec<String> = listed.lines().map(String::from).collect();
    let read = |p: &str| std::fs::read_to_string(wt.join(p)).ok();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let cov = crate::covmap::load_fresh(now);
    let base = match old_rev {
        Some(r) => Some(r.to_string()),
        None => mason_landing::git::run(wt, &["merge-base", "HEAD", "origin/develop"])
            .ok()
            .map(|b| b.trim().to_string()),
    };
    let old = |p: &str| old_text(wt, base.as_deref(), p);
    let picked = match inert {
        Some(_) => crate::affected::select_since(
            &pkgs,
            paths,
            &files,
            &read,
            &old,
            named,
            cov.as_ref(),
            budget,
            fine,
            false,
            inert,
        ),
        None => crate::affected::select_with(
            &pkgs,
            paths,
            &files,
            &read,
            &old,
            named,
            cov.as_ref(),
            budget,
            fine,
        ),
    };
    let mut groups = match picked {
        crate::affected::Pick::Some(g) => g,
        crate::affected::Pick::All { because } => return Err(because),
    };
    let smoke_only = smoke && groups.is_empty();
    let selected = crate::affected::selected_filters(&groups);
    // The groups filter the pick; the smoke and regression sets run whatever their tests' groups.
    let filtered = filter
        .map(|f| f(&pkgs, &crate::affected::render(&groups)))
        .filter(|f| !f.left.is_empty());
    let mut lines = vec![];
    let mut bare = vec![];
    let picks_of = std::mem::take(&mut groups);
    let mut groups = match &filtered {
        Some(f) => {
            lines = f.lines.clone();
            bare = f.bare.clone();
            Default::default()
        }
        None => picks_of.clone(),
    };
    let mut raw = vec![];
    if smoke {
        if let Ok(text) = std::fs::read_to_string(wt.join(SMOKE_FILE)) {
            raw = crate::affected::add_smoke(&mut groups, &text);
        }
    }
    // The regression set (decision 2756): a change to C0 code runs the tests of past develop reds.
    if regression {
        if let Ok(text) = std::fs::read_to_string(wt.join(REGRESSION_FILE)) {
            raw.extend(crate::affected::add_smoke(&mut groups, &text));
        }
    }
    // The notes and picks are the selection's, filtered or not.
    let described = if filtered.is_some() {
        &picks_of
    } else {
        &groups
    };
    let mut notes: Vec<String> = described.values().flat_map(|g| g.notes.clone()).collect();
    let mut bins: Vec<crate::affected::BinPick> =
        described.values().flat_map(|g| g.picks.clone()).collect();
    if !bins.is_empty() {
        let mut line = crate::affected::summary(&bins);
        if let Some(c) = &cov {
            line.push_str(&format!(
                "; {}; {}; {}",
                crate::covmap::age_note(c, now, crate::covmap::stale_count(c, &read)),
                crate::covmap::counts_note(c),
                crate::covmap::reads_note(c, now)
            ));
        }
        notes.insert(0, line);
    }
    // A package run whole for its manifest or build script has no binary pick: say it too.
    for (name, g) in described {
        if let (true, Some(why)) = (g.whole, &g.whole_why) {
            bins.push(crate::affected::BinPick {
                id: format!("{name} (package)"),
                whole: Some(why.clone()),
                ..Default::default()
            });
        }
    }
    let deferred: Vec<String> = described
        .values()
        .flat_map(|g| g.deferred.clone())
        .collect();
    let mut runs = crate::affected::render(&groups);
    runs.extend(raw);
    let grouped = filtered.map(|f| {
        bare.extend(runs.clone());
        lines.append(&mut runs);
        runs = std::mem::take(&mut lines);
        (f, Narrow::Targets(bare))
    });
    if runs.is_empty() && grouped.is_none() {
        return Err("no test target reads what changed".to_string());
    }
    if smoke_only {
        notes.insert(0, "nothing reached its tests (smoke only)".into());
    }
    Ok((
        Narrow::Targets(runs),
        notes,
        deferred,
        bins,
        selected,
        grouped,
    ))
}

/// What `run_check unit` runs (a suite whose `check` is `unit`): the library unit tests of the
/// changed crates and their dependents, and the integration-test targets the change itself edits
/// ([`crate::affected::own_unit_groups`]). `Err` says why nothing narrower than the suite's own
/// command can be given.
pub fn unit_narrow(wt: &Path, paths: &[String]) -> Result<Narrow, String> {
    let libs = changed_packages(wt, paths)
        .ok_or_else(|| "no packages found for your changes".to_string())?;
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ])
        .current_dir(wt)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .ok_or_else(|| "cargo metadata gave no package list".to_string())?;
    let meta: Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| "cargo metadata gave no package list".to_string())?;
    let root = std::fs::canonicalize(wt).map_err(|e| e.to_string())?;
    let pkgs = crate::affected::packages(&meta, &root)
        .ok_or_else(|| "cargo metadata gave no package list".to_string())?;
    let groups = crate::affected::own_unit_groups(&pkgs, &libs, paths);
    if groups.is_empty() {
        return Err("no unit tests read what changed".to_string());
    }
    Ok(Narrow::Targets(groups))
}

/// The directories whose new files every task adds for itself (stage note, decision record, exit
/// script). Decision 1978.
pub const OWN_FILE_DIRS: [&str; 3] = ["docs/stages/", "docs/decisions/", "scripts/exit/"];

/// Whether every one of `paths` is a file under [`OWN_FILE_DIRS`] that `is_new` says the change
/// adds (not edits). No paths is `false`.
pub fn only_new_own_files(paths: &[String], is_new: impl Fn(&str) -> bool) -> bool {
    !paths.is_empty()
        && paths
            .iter()
            .all(|p| OWN_FILE_DIRS.iter().any(|d| p.starts_with(d)) && is_new(p))
}

/// [`only_new_own_files`] for the worktree `wt`: a path is new when the merge base with
/// `origin/develop` does not have it. An unknown base or path is not new.
pub fn only_new_own_files_in(wt: &Path, paths: &[String]) -> bool {
    let base = mason_landing::git::run(wt, &["merge-base", "HEAD", "origin/develop"])
        .ok()
        .map(|b| b.trim().to_string());
    only_new_own_files_since(wt, base.as_deref(), paths)
}

/// [`only_new_own_files_in`] with the base given: a path is new when `base` does not have it
/// (the landing batch's `base..HEAD` union, decision 2056).
pub fn only_new_own_files_since(wt: &Path, base: Option<&str>, paths: &[String]) -> bool {
    only_new_own_files(paths, |p| {
        matches!(old_text(wt, base, p), crate::affected::Old::Absent)
    })
}

/// What `path` held at `base`, the merge base with `origin/develop`: what the selection compares
/// the worktree's text with to see which functions the change touches (decision 1656). A base or
/// a path git cannot answer for is `Unknown`, which runs the path's package whole.
fn old_text(wt: &Path, base: Option<&str>, path: &str) -> crate::affected::Old {
    use crate::affected::Old;
    let Some(base) = base else {
        return Old::Unknown;
    };
    let run = |args: &[&str]| mason_landing::git::run(wt, args).ok();
    match run(&["show", &format!("{base}:{path}")]) {
        Some(t) => Old::Text(t),
        None => match run(&["ls-tree", base, "--", path]) {
            Some(o) if o.trim().is_empty() => Old::Absent,
            _ => Old::Unknown,
        },
    }
}

/// The names of the workspace's packages in `wt`; `None` when cargo cannot say.
pub fn workspace_packages(wt: &Path) -> Option<Vec<String>> {
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ])
        .current_dir(wt)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let meta: Value = serde_json::from_slice(&out.stdout).ok()?;
    let names: Vec<String> = meta["packages"]
        .as_array()?
        .iter()
        .filter_map(|p| p["name"].as_str().map(String::from))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The owner-edited list of fast end-to-end targets every task's test step also runs.
pub const SMOKE_FILE: &str = ".mason/smoke-tests.txt";

/// The owner-edited regression set: tests that went red on develop before (decision 2756). Run
/// with a change to C0 code, and by the `regression` suite in a batch of a testing pause.
pub const REGRESSION_FILE: &str = ".mason/regression-tests.txt";

/// Does a change touch C0 code (the integrity tier of `.mason/tiers.toml`, #2897)? A path the
/// manifest does not name is C2, and a missing or unreadable manifest names none.
pub fn touches_c0(wt: &Path, paths: &[String]) -> bool {
    first_c0_path(wt, paths).is_some()
}

/// The first of `paths` that is C0 code, if any (see [`touches_c0`]).
pub fn first_c0_path(wt: &Path, paths: &[String]) -> Option<String> {
    use mason_definition::code_tiers::{Tier, Tiers};
    let text = std::fs::read_to_string(wt.join(".mason/tiers.toml")).ok()?;
    let tiers = Tiers::parse(&text).ok()?;
    paths
        .iter()
        .find(|p| tiers.tier_of(p, None).0 == Tier::C0)
        .cloned()
}

/// What the selector wants of a change, apart from the level the task filed (#3303): C0 code
/// wants at least `medium`; a path no test selection can place, or that reaches every target,
/// wants `full`. A change of docs and text only wants nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    /// The first C0 path.
    pub c0: Option<String>,
    /// Why the change cannot be placed or reaches everything.
    pub whole: Option<String>,
}

/// The first of `paths` that no coverage pick can place or that reaches every target: a root
/// manifest or lock, `build.rs`, a package manifest, `.mason/**`, a migration, or a file outside
/// `crates/` that is not docs, text or client source.
///
/// A path that a non-catch-all pattern of the project's `[impact]` map names is placed (it selects
/// the suites that pattern lists), so "outside every package" does not apply to it (#3535).
pub fn whole_run_why(
    paths: &[String],
    impact: Option<&mason_testing::model::ImpactMap>,
) -> Option<String> {
    paths.iter().find_map(|p| {
        let file = p.rsplit('/').next().unwrap_or(p);
        let why = if crate::affected::reaches_all(p, "") {
            "reaches every test target"
        } else if p.starts_with(".mason/") && p != SMOKE_FILE && p != REGRESSION_FILE {
            "is the pipeline's own configuration"
        } else if file == "Cargo.toml" || file == "build.rs" {
            "is a manifest or build script"
        } else if p.contains("migrations") {
            "is a migration"
        } else if !crate::affected::ignorable(p)
            && !impact.is_some_and(|m| impact_names(m, p))
            && !p.starts_with("crates/")
            && !p.starts_with("clients/")
            && !p.starts_with(".mason/")
        {
            "is outside every package, so no coverage pick can place it"
        } else {
            return None;
        };
        Some(format!("`{p}` {why}"))
    })
}

/// Does a non-catch-all pattern of `map` name `path`? Empty lists count: they place the path with
/// no suite.
fn impact_names(map: &mason_testing::model::ImpactMap, path: &str) -> bool {
    map.entries.iter().chain(&map.overrides).any(|(g, _)| {
        !matches!(g.as_str(), "**" | "*" | "**/*") && mason_testing::glob::matches(g, path)
    })
}

/// The `[impact]` map of the definition in `wt`, when it has one that parses.
fn impact_map_of(wt: &Path) -> Option<mason_testing::model::ImpactMap> {
    let text = std::fs::read_to_string(wt.join(".mason/mason.toml")).ok()?;
    // Any plugin step type: only the map is read here, and the definition was validated elsewhere.
    let def = mason_definition::parse_with(&text, mason_definition::Plugins::Any).ok()?;
    Some(def.testing.impact)
}

/// [`Wants`] for a change to `paths` in `wt`.
pub fn wants_for(wt: &Path, paths: &[String]) -> Wants {
    let map = impact_map_of(wt);
    Wants {
        c0: first_c0_path(wt, paths),
        whole: whole_run_why(paths, map.as_ref()),
    }
}

/// The level a test step or batch runs, and why (#3303).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effective {
    pub level: mason_core::testing_level::TestingLevel,
    pub filed: mason_core::testing_level::TestingLevel,
    /// The filer's word was exact.
    pub exact: bool,
    /// Why the selector widened the level (the level then differs from `filed`).
    pub widened_by: Option<String>,
    /// With `override`: what the selector wanted, when it was more than was run (forced narrowing).
    pub forced: Option<String>,
}

impl Effective {
    /// "filed smoke, widened to medium: C0 code in x.rs", "smoke (override); ...".
    pub fn line(&self) -> String {
        let (l, f) = (self.level.word(), self.filed.word());
        let mut s = match &self.widened_by {
            Some(why) => format!("testing level: filed {f}, widened to {l}: {why}"),
            None if self.exact => format!("testing level: {l} (override)"),
            None => format!("testing level: {l}"),
        };
        if let Some(why) = &self.forced {
            s.push_str(&format!(
                "; forced narrowing, the selector wanted more: {why}"
            ));
        }
        s
    }
}

/// The effective level: the filed one, widened by what the selector wants, never narrowed;
/// with `override` exactly the filed one (the narrowing is noted in `forced`).
pub fn effective_level(t: mason_core::testing_level::Testing, w: &Wants) -> Effective {
    use mason_core::testing_level::TestingLevel as L;
    let wanted = match (&w.whole, &w.c0) {
        (Some(why), _) => Some((L::Full, why.clone())),
        (None, Some(p)) => Some((L::Medium, format!("C0 code in {p}"))),
        (None, None) => None,
    };
    let mut e = Effective {
        level: t.level,
        filed: t.level,
        exact: t.exact,
        widened_by: None,
        forced: None,
    };
    if let Some((lv, why)) = wanted.filter(|(lv, _)| *lv > t.level) {
        if t.exact {
            e.forced = Some(format!("{} wanted, {why}", lv.word()));
        } else {
            e.level = lv;
            e.widened_by = Some(why);
        }
    }
    e
}

/// Each member's effective level for a batch whose union change wants `w`. A member that filed
/// no level counts as plain `medium`: it is neither widened nor narrowed, so a batch of such
/// members is selected as it always was.
pub fn member_levels(members: &[mason_core::testing_level::Testing], w: &Wants) -> Vec<Effective> {
    members
        .iter()
        .map(|t| {
            if t.filed || t.exact {
                effective_level(*t, w)
            } else {
                effective_level(Default::default(), &Wants::default())
            }
        })
        .collect()
}

/// The widest of the members' levels: what the batch runs. `None` when no member filed a level.
pub fn widest_level(
    members: &[mason_core::testing_level::Testing],
    w: &Wants,
) -> Option<Effective> {
    if !members.iter().any(|t| t.filed || t.exact) {
        return None;
    }
    member_levels(members, w)
        .into_iter()
        .reduce(|a, b| if b.level > a.level { b } else { a })
}

/// Is this a task filed `full` whose test step makes the `medium` pick plus the regression set,
/// leaving everything else to landing (decision 4060)? Not when the selector wants the whole run
/// (there is no measured pick for such a change) nor with `override`, which means exactly `full`.
pub fn full_narrows(t: mason_core::testing_level::Testing, w: &Wants) -> bool {
    t.filed
        && !t.exact
        && t.level == mason_core::testing_level::TestingLevel::Full
        && w.whole.is_none()
}

/// The line a test step says about the task's level; `None` for a task that filed none (the
/// default changes nothing).
pub fn step_line(t: mason_core::testing_level::Testing, w: &Wants) -> Option<String> {
    if full_narrows(t, w) {
        return Some("testing level: full: selected tests now, everything at landing".into());
    }
    (t.filed || t.exact).then(|| effective_level(t, w).line())
}

/// What a level runs in a cargo suite, apart from lint and the build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LevelRun {
    /// `none`: no test target.
    LintBuildOnly,
    /// `smoke` and `medium`: these targets.
    Pick(Narrow),
    /// `full`: the whole workspace and, too, the regression set's lines.
    Whole { regression: Vec<String> },
}

/// The selection a level maps to for a change to `paths`. `medium` is [`narrow_for`] with the
/// smoke set and, for C0 code, the regression set, as every test step made it before levels.
pub fn level_run(
    wt: &Path,
    paths: &[String],
    level: mason_core::testing_level::TestingLevel,
    named: &str,
) -> Result<LevelRun, String> {
    use mason_core::testing_level::TestingLevel as L;
    match level {
        L::None => Ok(LevelRun::LintBuildOnly),
        L::Smoke => narrow_for(wt, &[], true, true, false, named).map(LevelRun::Pick),
        L::Medium => narrow_for(wt, paths, true, true, regression_on(wt, paths, true), named)
            .map(LevelRun::Pick),
        L::Full => {
            let regression = std::fs::read_to_string(wt.join(REGRESSION_FILE))
                .map(|t| {
                    t.lines()
                        .map(|l| l.split('#').next().unwrap_or("").trim())
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            Ok(LevelRun::Whole { regression })
        }
    }
}

/// The regression set runs where the smoke set does (a task's test step, a batch) when the
/// change touches C0 code.
fn regression_on(wt: &Path, paths: &[String], smoke: bool) -> bool {
    smoke && touches_c0(wt, paths)
}

/// `-p a -p b`, for `{packages}`.
pub fn flags(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("-p {n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    /// core <- engine <- daemon; `lonely` depends on nothing and nothing on it.
    fn fixture() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(
            &r.join("Cargo.toml"),
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
        );
        let krate = |name: &str, deps: &[&str]| {
            let deps: String = deps
                .iter()
                .map(|d| format!("{d} = {{ path = \"../{d}\" }}\n"))
                .collect();
            write(
                &r.join(format!("crates/{name}/Cargo.toml")),
                &format!(
                    "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n{deps}"
                ),
            );
            write(&r.join(format!("crates/{name}/src/lib.rs")), "");
        };
        krate("mason-core", &[]);
        krate("mason-engine", &["mason-core"]);
        krate("mason-daemon", &["mason-engine"]);
        krate("lonely", &[]);
        d
    }

    fn pick(d: &tempfile::TempDir, paths: &[&str]) -> Option<Vec<String>> {
        let paths: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
        changed_packages(d.path(), &paths)
    }

    /// Decision 1656 rule 6 (was `scripts/exit/s665.sh`): a changed file outside a crate's
    /// `src/` cannot be placed by function, so with no coverage map the binaries it can reach run
    /// whole. `Cargo.lock` gives no narrowing at all.
    #[test]
    fn a_file_outside_src_runs_the_binaries_it_can_reach_whole() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(
            &r.join("Cargo.toml"),
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
        );
        for c in ["a", "b"] {
            write(
                &r.join(format!("crates/{c}/Cargo.toml")),
                &format!("[package]\nname = \"{c}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            );
            write(&r.join(format!("crates/{c}/src/lib.rs")), "");
        }
        for (file, body) in [
            ("crates/a/tests/support/mod.rs", ""),
            (
                "crates/a/tests/uses_support.rs",
                "mod support;\n#[test]\nfn t() {}\n",
            ),
            ("crates/a/tests/plain.rs", "#[test]\nfn t() {}\n"),
            (
                "crates/b/tests/reads_data.rs",
                "#[test]\nfn t() { include_str!(\"../../../data.toml\"); }\n",
            ),
            ("crates/b/tests/other.rs", "#[test]\nfn t() {}\n"),
            ("data.toml", "x = 1\n"),
        ] {
            write(&r.join(file), body);
        }
        let ok = std::process::Command::new(env!("CARGO"))
            .args(["generate-lockfile", "--offline", "-q"])
            .current_dir(r)
            .status()
            .unwrap();
        assert!(ok.success());
        mason_landing::git::run(r, &["init", "-q"]).unwrap();
        mason_landing::git::run(r, &["add", "-A"]).unwrap();
        let narrowed = |path: &str| {
            narrow_for(r, &[path.to_string()], true, false, false, "")
                .map(|n| n.describe())
                .unwrap()
        };
        let support = narrowed("crates/a/tests/support/mod.rs");
        assert!(support.contains("-p a"), "{support}");
        assert!(!support.contains("-p b"), "{support}");
        let data = narrowed("data.toml");
        assert!(data.contains("-p a") && data.contains("-p b"), "{data}");
        let lock = narrow_for(r, &["Cargo.lock".to_string()], true, false, false, "");
        assert_eq!(lock, Err("`Cargo.lock` changed".to_string()));
    }

    #[test]
    fn a_change_under_a_crate_selects_it_and_its_dependents_only() {
        let d = fixture();
        assert_eq!(
            pick(&d, &["crates/mason-daemon/src/x.rs"]),
            Some(vec!["mason-daemon".to_string()])
        );
        assert_eq!(
            pick(&d, &["crates/mason-engine/src/x.rs", "docs/stages/s1.md"]),
            Some(vec!["mason-daemon".to_string(), "mason-engine".to_string()])
        );
        assert_eq!(
            pick(&d, &["crates/mason-core/src/x.rs"]),
            Some(vec![
                "mason-core".to_string(),
                "mason-daemon".to_string(),
                "mason-engine".to_string()
            ])
        );
    }

    #[test]
    fn what_no_package_can_answer_for_gives_no_list() {
        let d = fixture();
        assert_eq!(pick(&d, &["Cargo.toml"]), None);
        assert_eq!(
            pick(&d, &["crates/lonely/src/x.rs", "rust-toolchain.toml"]),
            None
        );
        assert_eq!(pick(&d, &["docs/only.md"]), None);
        assert_eq!(pick(&d, &[]), None);
    }

    #[test]
    fn no_path_left_runs_the_smoke_set_alone_and_only_with_smoke() {
        let d = fixture();
        write(&d.path().join(SMOKE_FILE), "-p mason-core --lib\n");
        for args in [&["init", "-q"][..], &["add", "-A"]] {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(d.path())
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let smoke = Ok(Narrow::Targets(vec!["-p mason-core --lib".to_string()]));
        // Client files are dropped before this, so docs and exit scripts are all that is left.
        let docs = v(&["docs/stages/s1.md", "scripts/exit/s1.sh"]);
        assert_eq!(
            narrow_for(d.path(), &docs, true, true, false, "cargo test"),
            smoke
        );
        assert_eq!(
            narrow_for(d.path(), &v(&[SMOKE_FILE]), true, true, false, "cargo test"),
            smoke
        );
        assert_eq!(
            narrow_for(d.path(), &[], true, true, false, "cargo test"),
            smoke
        );
        assert!(narrow_for(d.path(), &[], true, false, false, "cargo test").is_err());
        let why = narrow_for(
            d.path(),
            &v(&["Cargo.lock"]),
            true,
            true,
            false,
            "cargo test",
        );
        assert_eq!(why, Err("`Cargo.lock` changed".to_string()));
        // With no coverage map a file outside every package can only be taken to reach every
        // test binary: each package runs (no word scan guesses otherwise, decision 1656).
        let Ok(Narrow::Targets(t)) =
            narrow_for(d.path(), &v(&["Makefile"]), true, true, false, "cargo test")
        else {
            panic!("a pick was expected");
        };
        for pkg in ["mason-core", "mason-engine", "mason-daemon", "lonely"] {
            assert!(t.contains(&format!("-p {pkg} --lib")), "{pkg}: {t:?}");
        }
    }

    fn testing(
        level: mason_core::testing_level::TestingLevel,
        exact: bool,
    ) -> mason_core::testing_level::Testing {
        mason_core::testing_level::Testing {
            level,
            exact,
            filed: true,
        }
    }

    fn level_fixture() -> tempfile::TempDir {
        let d = fixture();
        write(&d.path().join(SMOKE_FILE), "-p mason-core --lib\n");
        write(
            &d.path().join(REGRESSION_FILE),
            "-p lonely --lib -- once::tests::went_red\n",
        );
        git_init(&d);
        d
    }

    #[test]
    fn level_none_selects_lint_and_build_only() {
        let d = level_fixture();
        let p = vec!["crates/mason-core/src/lib.rs".to_string()];
        let r = level_run(
            d.path(),
            &p,
            mason_core::testing_level::TestingLevel::None,
            "cargo test",
        );
        assert_eq!(r, Ok(LevelRun::LintBuildOnly));
    }

    #[test]
    fn level_smoke_selects_the_smoke_set() {
        let d = level_fixture();
        let p = vec!["crates/mason-engine/src/lib.rs".to_string()];
        let r = level_run(
            d.path(),
            &p,
            mason_core::testing_level::TestingLevel::Smoke,
            "cargo test",
        );
        assert_eq!(
            r,
            Ok(LevelRun::Pick(Narrow::Targets(vec![
                "-p mason-core --lib".to_string()
            ])))
        );
    }

    #[test]
    fn level_medium_matches_todays_selection() {
        let d = level_fixture();
        let p = vec!["crates/mason-engine/src/lib.rs".to_string()];
        let today = narrow_for(
            d.path(),
            &p,
            true,
            true,
            regression_on(d.path(), &p, true),
            "cargo test",
        );
        let r = level_run(
            d.path(),
            &p,
            mason_core::testing_level::TestingLevel::Medium,
            "cargo test",
        );
        assert_eq!(r, today.map(LevelRun::Pick));
        // A C0 change keeps the regression lines, as today.
        write(
            &d.path().join(".mason/tiers.toml"),
            "[[rule]]\ntier = \"C0\"\npaths = [\"crates/mason-core/src/**\"]\nreason = \"the log\"\n",
        );
        let c0 = vec!["crates/mason-core/src/lib.rs".to_string()];
        let today = narrow_for(
            d.path(),
            &c0,
            true,
            true,
            regression_on(d.path(), &c0, true),
            "cargo test",
        );
        let r = level_run(
            d.path(),
            &c0,
            mason_core::testing_level::TestingLevel::Medium,
            "cargo test",
        );
        assert_eq!(r, today.clone().map(LevelRun::Pick));
        assert!(targets(today).iter().any(|l| l.contains("went_red")));
    }

    #[test]
    fn level_full_selects_the_whole_workspace_and_regression_set() {
        let d = level_fixture();
        let r = level_run(
            d.path(),
            &[],
            mason_core::testing_level::TestingLevel::Full,
            "cargo test",
        );
        assert_eq!(
            r,
            Ok(LevelRun::Whole {
                regression: vec!["-p lonely --lib -- once::tests::went_red".to_string()]
            })
        );
    }

    #[test]
    fn c0_change_widens_smoke_to_medium() {
        use mason_core::testing_level::TestingLevel as L;
        let d = level_fixture();
        write(
            &d.path().join(".mason/tiers.toml"),
            "[[rule]]\ntier = \"C0\"\npaths = [\"crates/mason-core/src/**\"]\nreason = \"the log\"\n",
        );
        let w = wants_for(d.path(), &["crates/mason-core/src/lib.rs".to_string()]);
        let e = effective_level(testing(L::Smoke, false), &w);
        assert_eq!(e.level, L::Medium);
        assert_eq!(
            e.line(),
            "testing level: filed smoke, widened to medium: C0 code in crates/mason-core/src/lib.rs"
        );
        // Not C0, not whole-run: the filed level stands.
        let w = wants_for(d.path(), &["crates/mason-engine/src/lib.rs".to_string()]);
        assert_eq!(
            effective_level(testing(L::Smoke, false), &w).level,
            L::Smoke
        );
    }

    #[test]
    fn unplaced_path_widens_to_full() {
        use mason_core::testing_level::TestingLevel as L;
        let d = level_fixture();
        for p in [
            "Cargo.toml",
            "Makefile",
            ".mason/suites.toml",
            "crates/a/build.rs",
            "crates/store/src/migrations.rs",
        ] {
            let w = wants_for(d.path(), &[p.to_string()]);
            assert!(w.whole.is_some(), "{p}");
            assert_eq!(
                effective_level(testing(L::None, false), &w).level,
                L::Full,
                "{p}"
            );
        }
        // Docs and text keep the filed level.
        let w = wants_for(
            d.path(),
            &["docs/a.md".to_string(), "README.md".to_string()],
        );
        assert_eq!(w, Wants::default());
        assert_eq!(effective_level(testing(L::None, false), &w).level, L::None);
    }

    fn level_of(d: &Path, p: &str) -> mason_core::testing_level::TestingLevel {
        use mason_core::testing_level::TestingLevel as L;
        effective_level(testing(L::Medium, false), &wants_for(d, &[p.to_string()])).level
    }

    fn with_map(map: &str) -> tempfile::TempDir {
        let d = level_fixture();
        // A definition needs a schema and a first step to parse at all.
        let head =
            "schema = 1\nstart = \"s\"\n[step.s]\ntype = \"landing\"\ncategory = \"landing\"\n";
        write(&d.path().join(".mason/mason.toml"), &format!("{head}{map}"));
        d
    }

    const MAP: &str = "[impact]\n\".github/**\" = [\"a\"]\n\"schemas/**\" = [\"a\"]\n\"DJukeboxClient/**\" = [\"b\"]\n\".gitignore\" = []\n";

    #[test]
    fn a_path_the_impact_map_names_does_not_widen_to_full() {
        use mason_core::testing_level::TestingLevel as L;
        let d = with_map(MAP);
        for p in [
            ".github/workflows/ci.yml",
            "schemas/mason.proto",
            ".gitignore",
        ] {
            assert_eq!(level_of(d.path(), p), L::Medium, "{p}");
        }
        // MASON's own definition is read and places the paths the ticket named.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let map = impact_map_of(&repo).expect("this repository's definition parses");
        for p in [".github/workflows/ci.yml", "schemas/mason.proto"] {
            assert_eq!(whole_run_why(&[p.to_string()], Some(&map)), None, "{p}");
        }
    }

    #[test]
    fn a_project_without_a_crates_layout_keeps_the_filed_level_for_mapped_sources() {
        use mason_core::testing_level::TestingLevel as L;
        let d = with_map(MAP);
        assert_eq!(
            level_of(d.path(), "DJukeboxClient/Sources/App.swift"),
            L::Medium
        );
    }

    #[test]
    fn an_unmapped_path_outside_every_package_still_widens_to_full() {
        use mason_core::testing_level::TestingLevel as L;
        let d = with_map(MAP);
        assert_eq!(level_of(d.path(), "Makefile"), L::Full);
        assert_eq!(level_of(d.path(), "tools/x.py"), L::Full);
        // A catch-all pattern does not place anything.
        let d = with_map("[impact]\n\"**\" = [\"a\"]\n");
        assert_eq!(level_of(d.path(), "Makefile"), L::Full);
    }

    #[test]
    fn override_keeps_the_filed_level() {
        use mason_core::testing_level::TestingLevel as L;
        let w = Wants {
            c0: None,
            whole: Some("`Cargo.toml` is a manifest or build script".into()),
        };
        let e = effective_level(testing(L::Smoke, true), &w);
        assert_eq!(e.level, L::Smoke);
        assert!(e.widened_by.is_none());
        let line = e.line();
        assert!(
            line.contains("forced narrowing") && line.contains("full wanted"),
            "{line}"
        );
        // Nothing wanted more: no forced note.
        assert!(effective_level(testing(L::Smoke, true), &Wants::default())
            .forced
            .is_none());
    }

    #[test]
    fn selector_never_narrows_below_the_filed_level() {
        use mason_core::testing_level::TestingLevel as L;
        for filed in [L::None, L::Smoke, L::Medium, L::Full] {
            for w in [
                Wants::default(),
                Wants {
                    c0: Some("a.rs".into()),
                    whole: None,
                },
                Wants {
                    c0: None,
                    whole: Some("x".into()),
                },
            ] {
                assert!(effective_level(testing(filed, false), &w).level >= filed);
            }
        }
        let e = effective_level(testing(L::Full, false), &Wants::default());
        assert_eq!((e.level, e.widened_by), (L::Full, None));
    }

    fn git_init(d: &tempfile::TempDir) {
        for args in [&["init", "-q"][..], &["add", "-A"]] {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(d.path())
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
    }

    fn targets(n: Result<Narrow, String>) -> Vec<String> {
        match n {
            Ok(Narrow::Targets(t)) => t,
            other => panic!("a pick was expected: {other:?}"),
        }
    }

    #[test]
    fn the_regression_lines_are_added_only_when_asked_and_a_missing_file_adds_nothing() {
        let d = fixture();
        write(&d.path().join(SMOKE_FILE), "-p mason-core --lib\n");
        git_init(&d);
        let docs = vec!["docs/stages/s1.md".to_string()];
        // No regression file: nothing added and no error, with or without the flag.
        let plain = narrow_for(d.path(), &docs, true, true, false, "cargo test");
        assert_eq!(
            narrow_for(d.path(), &docs, true, true, true, "cargo test"),
            plain
        );
        assert_eq!(targets(plain), vec!["-p mason-core --lib".to_string()]);
        write(
            &d.path().join(REGRESSION_FILE),
            "# past reds\n-p mason-engine --lib -- once::tests::went_red\n",
        );
        let with = targets(narrow_for(d.path(), &docs, true, true, true, "cargo test"));
        assert!(
            with.contains(&"-p mason-engine --lib -- once::tests::went_red".to_string()),
            "{with:?}"
        );
        assert!(
            with.contains(&"-p mason-core --lib".to_string()),
            "{with:?}"
        );
        let without = targets(narrow_for(d.path(), &docs, true, true, false, "cargo test"));
        assert!(
            !without.iter().any(|l| l.contains("went_red")),
            "{without:?}"
        );
    }

    #[test]
    fn only_a_change_to_c0_code_turns_the_regression_set_on() {
        let d = fixture();
        write(
            &d.path().join(".mason/tiers.toml"),
            "[[rule]]\ntier = \"C0\"\npaths = [\"crates/mason-core/src/**\"]\nreason = \"the log\"\n\n\
             [[rule]]\ntier = \"C3\"\npaths = [\"crates/lonely/src/**\"]\nreason = \"leaf\"\n",
        );
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(touches_c0(d.path(), &v(&["crates/mason-core/src/a.rs"])));
        assert!(touches_c0(
            d.path(),
            &v(&["crates/lonely/src/a.rs", "crates/mason-core/src/a.rs"])
        ));
        assert!(!touches_c0(d.path(), &v(&["crates/lonely/src/a.rs"])));
        // A path the manifest does not know is C2.
        assert!(!touches_c0(d.path(), &v(&["crates/mason-engine/src/a.rs"])));
        assert!(regression_on(
            d.path(),
            &v(&["crates/mason-core/src/a.rs"]),
            true
        ));
        assert!(!regression_on(
            d.path(),
            &v(&["crates/mason-core/src/a.rs"]),
            false
        ));
        assert!(!regression_on(
            d.path(),
            &v(&["crates/lonely/src/a.rs"]),
            true
        ));
        // No manifest: no path is C0.
        let none = fixture();
        assert!(!touches_c0(
            none.path(),
            &v(&["crates/mason-core/src/a.rs"])
        ));
    }

    /// For `scripts/exit/s703.sh`: a coverage map of the fixture workspace at `origin/develop`
    /// (the base the pick compares with) in which only `m1::one` of the `a/it` target runs
    /// `shapes::area`, installed as the daemon's map. The fixture has no real coverage run.
    fn probe_map(root: &Path) {
        use crate::covtext::{fn_hashes, residue_hash};
        use std::collections::BTreeSet;
        let git = |args: &[&str]| mason_landing::git::run(root, args).unwrap_or_default();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut map = crate::covmap::CoverageMap::new("probe", now);
        map.bins
            .insert("a/it".into(), "crates/a/tests/it/main.rs".into());
        let base_text = |f: &str| git(&["show", &format!("origin/develop:{f}")]);
        for f in git(&["ls-tree", "-r", "--name-only", "origin/develop"]).lines() {
            if f.ends_with(".rs") {
                map.file_hashes
                    .insert(f.to_string(), residue_hash(&base_text(f)));
            }
        }
        let tests = [
            (
                "m1::one",
                vec![
                    "crates/a/tests/it/m1.rs::one",
                    "crates/a/src/shapes.rs::area",
                ],
            ),
            ("m1::two", vec!["crates/a/tests/it/m1.rs::two"]),
            ("m2::one", vec!["crates/a/tests/it/m2.rs::one"]),
            ("m2::two", vec!["crates/a/tests/it/m2.rs::two"]),
            ("m3::one", vec!["crates/a/tests/it/m3.rs::one"]),
            ("m3::two", vec!["crates/a/tests/it/m3.rs::two"]),
        ];
        for (name, fns) in tests {
            let fns: BTreeSet<String> = fns.iter().map(|s| s.to_string()).collect();
            for k in &fns {
                let (file, f) = k.rsplit_once("::").unwrap_or((k, ""));
                if let Some(h) = fn_hashes(&base_text(file)).get(f) {
                    map.fn_hashes.insert(k.clone(), *h);
                }
            }
            map.insert_test("a/it", name, &fns, &BTreeSet::new());
        }
        let dir = root.join(".probe-map");
        std::fs::create_dir_all(&dir).expect("map dir");
        std::fs::write(crate::covmap::file_in(&dir), map.encode()).expect("write map");
        crate::covmap::set_dir(dir);
    }

    /// The entry point `scripts/exit/s703.sh` drives: with `MASON_NARROW_PROBE_ROOT` set it
    /// narrows `MASON_NARROW_PROBE_PATHS` (space separated) in that workspace as the test step
    /// does and prints one `NARROW: ...` line. Without it, nothing happens.
    #[test]
    fn narrow_probe() {
        let (Ok(root), Ok(paths)) = (
            std::env::var("MASON_NARROW_PROBE_ROOT"),
            std::env::var("MASON_NARROW_PROBE_PATHS"),
        ) else {
            return;
        };
        let paths: Vec<String> = paths.split_whitespace().map(String::from).collect();
        let named = std::env::var("MASON_NARROW_PROBE_NAMED").unwrap_or_default();
        if std::env::var("MASON_NARROW_PROBE_COVERED").is_ok() {
            probe_map(Path::new(&root));
        }
        match narrow_for(Path::new(&root), &paths, true, false, false, &named) {
            Ok(n) => println!("NARROW: {}", n.describe()),
            Err(why) => println!("NARROW: runs whole because {why}"),
        }
    }

    #[test]
    fn flags_are_one_p_each() {
        assert_eq!(flags(&["a".into(), "b".into()]), "-p a -p b");
    }

    #[test]
    fn target_groups_run_one_after_the_other_and_all_must_pass() {
        let n = Narrow::Targets(vec!["-p a --lib --doc".into(), "-p b --test t".into()]);
        let run = expand("X {tests_for_change}", &n, false);
        assert_eq!(
            run,
            "mason_narrow_rc=0; ( X -p a --lib --doc ) || mason_narrow_rc=1; ( X -p b --test t ) || mason_narrow_rc=1; [ $mason_narrow_rc -eq 0 ]"
        );
        let build = expand("X {tests_for_change} --no-run", &n, true);
        assert_eq!(
            build,
            "( X -p a --lib --no-run ) && ( X -p b --test t --no-run )"
        );
        let one = Narrow::Targets(vec!["-p a --test t".into()]);
        assert_eq!(
            expand("x {tests_for_change}", &one, false),
            "x -p a --test t"
        );
        let pk = Narrow::Packages(vec!["a".into(), "b".into()]);
        assert_eq!(expand("x {tests_for_change}", &pk, false), "x -p a -p b");
        assert_eq!(expand("x {packages}", &pk, true), "x -p a -p b");
    }

    const DEV: &str = r#": {packages}; RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" {project_test} {tests_for_change} --config 'target."cfg(unix)".runner=["env","RUSTC_BOOTSTRAP=1"]' -- -Z unstable-options --report-time"#;

    #[test]
    fn expand_puts_a_filter_after_the_templates_own_dashes() {
        let n = Narrow::Targets(vec!["-p mason-daemon --test it -- limits:: remote::".into()]);
        let out = expand(DEV, &n, false);
        assert_eq!(out.matches(" -- ").count(), 1, "{out}");
        let (before, after) = out.split_once(" -- ").unwrap();
        assert!(before.contains("--test it --config"), "{out}");
        assert_eq!(after, "-Z unstable-options --report-time limits:: remote::");
    }

    #[test]
    fn expand_two_groups_one_filtered() {
        let n = Narrow::Targets(vec![
            "-p mason-daemon --test it -- limits::".into(),
            "-p mason-core --lib".into(),
        ]);
        let out = expand(DEV, &n, false);
        assert!(out.starts_with("mason_narrow_rc=0; ( "), "{out}");
        assert!(!out.contains("mason_rc"), "{out}");
        assert!(
            out.contains("--test it --config") && out.contains("--report-time limits:: ) ||"),
            "{out}"
        );
        assert!(
            out.contains("-p mason-core --lib --config") && out.contains("--report-time ) ||"),
            "{out}"
        );
        assert_eq!(out.matches(" -- ").count(), 2, "{out}");
    }

    const SHARD: &str = r#"MASON_TEST_HELPERS_BUILT=1 python3 -I "${MASON_GATES:-.}/scripts/test-shard.py" -- {project_test} {tests_for_change} --config 'target."cfg(unix)".runner=["env","RUSTC_BOOTSTRAP=1"]' -- -Z unstable-options --report-time"#;

    #[test]
    fn several_groups_of_a_shard_template_are_one_call_of_the_script() {
        let n = Narrow::Targets(vec![
            "-p mason-daemon --test it -- limits:: remote::".into(),
            "-p mason-core --lib".into(),
            "-p mason-store --test store".into(),
        ]);
        let out = expand(SHARD, &n, false);
        assert_eq!(out.matches("test-shard.py").count(), 1, "{out}");
        assert_eq!(out.matches(" +++ ").count(), 2, "{out}");
        assert!(!out.contains("mason_narrow_rc"), "{out}");
        assert!(
            out.starts_with("MASON_TEST_HELPERS_BUILT=1 python3 -I "),
            "{out}"
        );
        let groups: Vec<&str> = out.split(" +++ ").collect();
        assert!(groups[0].contains("--test it --config"), "{out}");
        // A group's own filter ends its own group, after the template's libtest flags.
        assert!(
            groups[0].ends_with("--report-time limits:: remote::"),
            "{out}"
        );
        assert!(
            groups[1].starts_with("{project_test} -p mason-core --lib --config"),
            "{out}"
        );
        assert!(groups[1].ends_with("--report-time"), "{out}");
        assert!(
            groups[2].contains("-p mason-store --test store --config"),
            "{out}"
        );
    }

    #[test]
    fn one_group_of_a_shard_template_and_a_build_are_as_before() {
        let one = Narrow::Targets(vec!["-p mason-core --lib".into()]);
        assert!(!expand(SHARD, &one, false).contains("+++"));
        let two = Narrow::Targets(vec!["-p a --lib".into(), "-p b --lib -- x::".into()]);
        let build = "cargo test {tests_for_change} --no-run";
        assert_eq!(
            expand(build, &two, true),
            "( cargo test -p a --lib --no-run ) && ( cargo test -p b --lib --no-run )"
        );
    }

    #[test]
    fn a_shard_template_with_something_chained_after_the_script_runs_its_groups_in_turn() {
        let two = Narrow::Targets(vec!["-p a --lib".into(), "-p b --lib".into()]);
        let out = expand(
            "python3 scripts/test-shard.py -- cargo test {tests_for_change} && echo done",
            &two,
            false,
        );
        assert!(out.starts_with("mason_narrow_rc=0; ( "), "{out}");
        assert!(!out.contains("+++"), "{out}");
    }

    #[test]
    fn expand_starts_dashes_when_the_template_has_none() {
        let n = Narrow::Targets(vec!["-p a --test it -- m::".into()]);
        assert_eq!(
            expand("cargo test {tests_for_change} --no-fail-fast", &n, false),
            "cargo test -p a --test it --no-fail-fast -- m::"
        );
    }

    #[test]
    fn s2311_expand_folds_plain_package_groups_into_one_run() {
        let n = Narrow::Targets(vec![
            "-p a".into(),
            "-p b".into(),
            "-p d --test it -- x::".into(),
            "-p c".into(),
        ]);
        let out = expand("cargo test {tests_for_change}", &n, false);
        assert_eq!(
            out,
            "mason_narrow_rc=0; ( cargo test -p a -p b -p c ) || mason_narrow_rc=1; ( cargo test -p d --test it -- x:: ) || mason_narrow_rc=1; [ $mason_narrow_rc -eq 0 ]"
        );
        assert_eq!(out.matches("( cargo test").count(), 2, "{out}");
    }

    #[test]
    fn s2311_expand_build_folds_plain_package_groups_into_one_no_run() {
        let n = Narrow::Targets(vec![
            "-p a".into(),
            "-p b".into(),
            "-p d --test it -- x::".into(),
            "-p c".into(),
        ]);
        let out = expand("cargo test {tests_for_change} --no-run", &n, true);
        assert_eq!(
            out,
            "( cargo test -p a -p b -p c --no-run ) && ( cargo test -p d --test it --no-run )"
        );
        assert_eq!(out.matches("--no-run").count(), 2, "{out}");
        // Only plain groups: one command, no chain.
        let only = Narrow::Targets(vec!["-p a".into(), "-p b".into(), "-p a".into()]);
        assert_eq!(
            expand("cargo test {tests_for_change} --no-run", &only, true),
            "cargo test -p a -p b --no-run"
        );
        assert_eq!(
            expand("cargo test {tests_for_change}", &only, false),
            "cargo test -p a -p b"
        );
    }

    #[test]
    fn s2311_only_name_only_groups_are_plain() {
        assert_eq!(plain_packages("-p a"), Some(vec!["a".to_string()]));
        assert_eq!(
            plain_packages("--package a -p b --package=c"),
            Some(vec!["a".into(), "b".into(), "c".into()])
        );
        for g in [
            "-p a --lib",
            "-p a --doc",
            "-p a --test it",
            "-p a -- x::",
            "-p",
            "",
        ] {
            assert_eq!(plain_packages(g), None, "{g}");
        }
        let groups: Vec<String> = vec!["-p a --lib".into(), "-p b".into()];
        assert_eq!(
            fold_plain(&groups),
            groups,
            "one plain group stays as it is"
        );
    }

    #[test]
    fn s2311_member_names_are_the_workspace_members() {
        let meta = serde_json::json!({
            "workspace_members": ["a 0.1.0 (path+file:///w/a)", "b 0.1.0 (path+file:///w/b)"],
            "packages": [
                {"id": "a 0.1.0 (path+file:///w/a)", "name": "a"},
                {"id": "b 0.1.0 (path+file:///w/b)", "name": "b"},
                {"id": "z 1.0.0 (registry)", "name": "z"}
            ]
        });
        let names: Vec<String> = member_names(&meta).unwrap().into_iter().collect();
        assert_eq!(names, vec!["a", "b"]);
        let n = Narrow::Targets(vec!["-p a".into(), "-p b --lib".into(), "-p b".into()]);
        assert_eq!(
            whole_packages(&n).into_iter().collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn expand_build_still_drops_the_filter() {
        let n = Narrow::Targets(vec!["-p a --test it -- m::".into()]);
        assert_eq!(
            expand("cargo test {tests_for_change} --no-run", &n, true),
            "cargo test -p a --test it --no-run"
        );
    }
}
