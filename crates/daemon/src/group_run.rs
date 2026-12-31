// SPDX-License-Identifier: GPL-3.0-or-later

//! What a step runs of a selection under a project's test groups (`docs/test-groups.md`): the
//! picked cargo command lines less the tests the step's groups leave out, and less those already
//! green on the same tree.
//!
//! A test is left out with libtest's `--skip`, which matches substrings, so a name that would
//! also skip a test that is to run is left in the run. A test left out is not run and is never
//! evidence: the run that leaves one out is a narrowed run.

use crate::affected::Pkg;
use crate::daemon::Daemon;
use crate::filtercheck::Known;
use mason_core::test_groups::Step;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The label of a test that has no recorded time.
const UNMEASURED: &str = "unmeasured";

/// What a step runs of a selection.
pub struct Plan<'a> {
    pub d: &'a Daemon,
    pub project: &'a str,
    /// The suite, then the suites whose recorded times also hold for it.
    pub suites: Vec<String>,
    pub step: Step,
    /// Tests that run whatever their group: reds to prove again, and in `develop` the tests the
    /// change adds or edits and those the agent names.
    pub forced: BTreeSet<String>,
    /// Tests that need not run again: green already on this tree, or passed for a batch member
    /// with nothing since that reaches them. Left out even when `forced`, which speaks for the
    /// group alone: the caller takes out what must run.
    pub credited: BTreeSet<String>,
}

/// The lines a step runs and what it leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filtered {
    /// The command lines, the names left out passed as libtest arguments.
    pub lines: Vec<String>,
    /// The lines without them, for a runner that reads [`Filtered::left`] from a file.
    pub bare: Vec<String>,
    /// The names not run.
    pub left: Vec<String>,
    /// The picked tests that still run.
    pub kept: Vec<String>,
    /// Picked tests in all.
    pub picked: usize,
    /// Left out by their group, per group.
    pub by_group: BTreeMap<String, usize>,
    /// Those of [`Filtered::left`] that their group leaves out.
    pub grouped: Vec<String>,
    /// Left out because this tree already has them green.
    pub credited: usize,
    /// Would have been left out by their group, but the command had no room ([`fit_left_out`]).
    pub unfit_grouped: usize,
    /// The same for the tests already green.
    pub unfit_credited: usize,
    /// Those of `credited` that passed on an earlier tree of the task, with nothing since that
    /// reaches them.
    pub earlier: usize,
}

impl Filtered {
    /// Nothing is left to run.
    pub fn nothing(&self) -> bool {
        self.lines.is_empty()
    }

    /// "test groups: 41 of 212 picked tests left out (slow 3, medium 38)".
    pub fn note(&self) -> String {
        let mut parts = vec![];
        let grouped: usize = self.by_group.values().sum();
        if grouped > 0 {
            let by: Vec<String> = self
                .by_group
                .iter()
                .map(|(g, n)| format!("{g} {n}"))
                .collect();
            parts.push(format!(
                "test groups: {grouped} of {} picked tests left out ({})",
                self.picked,
                by.join(", ")
            ));
        }
        if self.credited > self.earlier {
            parts.push(format!(
                "test groups: {} picked test(s) already green on this tree, not run again",
                self.credited - self.earlier
            ));
        }
        if self.earlier > 0 {
            parts.push(format!(
                "{} picked test(s) passed earlier in this task and nothing since reaches them, \
                 not run again",
                self.earlier
            ));
        }
        let unfit = self.unfit_grouped + self.unfit_credited;
        if unfit > 0 {
            parts.push(format!("{unfit} more did not fit the command"));
        }
        parts.join("; ")
    }
}

/// One command line of a pick: `-p a --lib --test it -- filter filter`.
struct Line<'a> {
    head: &'a str,
    filters: Vec<&'a str>,
    pkgs: Vec<&'a str>,
    lib: bool,
    bins: bool,
    bin: Vec<&'a str>,
    tests: Vec<&'a str>,
    doc: bool,
}

impl<'a> Line<'a> {
    fn parse(line: &'a str) -> Line<'a> {
        let (head, tail) = match line.split_once(" -- ") {
            Some((h, t)) => (h, t),
            None => (line, ""),
        };
        let mut l = Line {
            head,
            filters: tail.split_whitespace().collect(),
            pkgs: vec![],
            lib: false,
            bins: false,
            bin: vec![],
            tests: vec![],
            doc: false,
        };
        let mut words = head.split_whitespace();
        while let Some(w) = words.next() {
            match w {
                "-p" | "--package" => l.pkgs.extend(words.next()),
                "--lib" => l.lib = true,
                "--bins" => l.bins = true,
                "--bin" => l.bin.extend(words.next()),
                "--test" => l.tests.extend(words.next()),
                "--doc" => l.doc = true,
                _ => {}
            }
        }
        l
    }

    /// No target selector: every target of its packages.
    fn all_targets(&self) -> bool {
        !(self.lib || self.bins || self.doc || !self.bin.is_empty() || !self.tests.is_empty())
    }

    fn reaches(&self, at: &Target<'_>) -> bool {
        if !self.pkgs.is_empty() && !self.pkgs.contains(&at.pkg) {
            return false;
        }
        if self.all_targets() {
            return true;
        }
        match at.kind {
            Kind::Lib => self.lib,
            Kind::Bin(b) => self.bins || self.bin.contains(&b),
            Kind::Test(t) => self.tests.contains(&t),
        }
    }
}

enum Kind<'a> {
    Lib,
    Bin(&'a str),
    Test(&'a str),
}

struct Target<'a> {
    pkg: &'a str,
    kind: Kind<'a>,
}

/// The test binary a source file's tests are built into.
fn target_of<'a>(pkgs: &'a [Pkg], path: &'a [String]) -> Option<Target<'a>> {
    let dir_len = |p: &Pkg| p.dir.split('/').filter(|s| !s.is_empty()).count();
    let p = pkgs
        .iter()
        .filter(|p| {
            let d: Vec<&str> = p.dir.split('/').filter(|s| !s.is_empty()).collect();
            path.len() >= d.len() && d.iter().zip(path).all(|(a, b)| a == b)
        })
        .max_by_key(|p| dir_len(p))?;
    let rest: Vec<&str> = path[dir_len(p)..].iter().map(String::as_str).collect();
    let kind = match rest.as_slice() {
        ["tests", t, ..] => Kind::Test(t),
        ["src", "bin", b, ..] => Kind::Bin(b),
        _ => match (&p.lib, p.bins.first()) {
            (None, Some(b)) => Kind::Bin(b),
            _ => Kind::Lib,
        },
    };
    Some(Target { pkg: &p.name, kind })
}

/// Whether a name can go on a command line as it is.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
}

/// `lines` (a pick's cargo command lines) as `plan`'s step runs them. `known` is the worktree's
/// tests ([`crate::filtercheck::universe`]).
pub fn apply(plan: &Plan<'_>, pkgs: &[Pkg], known: &[Known], lines: &[String]) -> Filtered {
    let same = || Filtered {
        lines: lines.to_vec(),
        bare: lines.to_vec(),
        ..Filtered::default()
    };
    if plan.credited.is_empty() && crate::test_groups::groups_of(plan.d, plan.project).is_none() {
        return same();
    }
    let parsed: Vec<Line<'_>> = lines.iter().map(|l| Line::parse(l)).collect();
    // Every name that is known: the worktree's, the recorded ones, and the exact filters.
    let mut all: BTreeSet<String> = known.iter().map(|k| k.full.clone()).collect();
    for s in &plan.suites {
        let rows = plan.d.store.test_group_rows(plan.project, Some(s));
        all.extend(rows.unwrap_or_default().into_iter().map(|r| r.test));
    }
    for l in &parsed {
        for f in &l.filters {
            if plain(f) && !f.ends_with("::") && !all.iter().any(|n| n.contains(f)) {
                all.insert(f.to_string());
            }
        }
    }
    let at: Vec<(Target<'_>, &str)> = known
        .iter()
        .filter_map(|k| Some((target_of(pkgs, &k.path)?, k.full.as_str())))
        .collect();
    // What each line picks: the tests of its targets, or those its filters match.
    let candidates: Vec<BTreeSet<&str>> = parsed
        .iter()
        .map(|l| {
            if l.doc {
                return BTreeSet::new();
            }
            let matched = |n: &str| l.filters.iter().any(|f| n.contains(f));
            let mut c: BTreeSet<&str> = at
                .iter()
                .filter(|(t, n)| l.reaches(t) && (l.filters.is_empty() || matched(n)))
                .map(|(_, n)| *n)
                .collect();
            // A filter may name a test the worktree scan cannot see (a macro's).
            if !l.filters.is_empty() {
                let unseen: Vec<&str> = all
                    .iter()
                    .map(String::as_str)
                    .filter(|n| matched(n) && !at.iter().any(|(_, k)| k == n))
                    .collect();
                c.extend(unseen);
            }
            c
        })
        .collect();
    let picked: BTreeSet<&str> = candidates.iter().flatten().copied().collect();
    let names: Vec<String> = picked.iter().map(|n| n.to_string()).collect();
    let suites: Vec<&str> = plan.suites.iter().map(String::as_str).collect();
    let forced = |n: &str| plan.forced.contains(n);
    let mut label: BTreeMap<&str, String> =
        crate::test_groups::left_out_in(plan.d, plan.project, &suites, &names, plan.step)
            .into_iter()
            .filter(|(n, _)| !forced(n))
            .filter_map(|(n, g)| {
                let n = *picked.get(n.as_str())?;
                Some((n, g.unwrap_or_else(|| UNMEASURED.to_string())))
            })
            .collect();
    let mut left: BTreeSet<&str> = label.keys().copied().collect();
    left.extend(
        picked
            .iter()
            .copied()
            .filter(|n| plan.credited.contains(*n)),
    );
    left.retain(|n| plain(n));
    // `--skip` matches substrings: a name that would also skip a test that runs stays in.
    loop {
        let unsafe_names: Vec<&str> = left
            .iter()
            .copied()
            .filter(|l| {
                all.iter()
                    .any(|k| k != l && k.contains(l) && !left.contains(k.as_str()))
            })
            .collect();
        if unsafe_names.is_empty() {
            break;
        }
        for n in unsafe_names {
            left.remove(n);
        }
    }
    if left.is_empty() {
        return same();
    }
    label.retain(|n, _| left.contains(n));

    let mut out = Filtered {
        picked: picked.len(),
        credited: left.iter().filter(|n| !label.contains_key(*n)).count(),
        left: left.iter().map(|n| n.to_string()).collect(),
        kept: picked
            .iter()
            .filter(|n| !left.contains(*n))
            .map(|n| n.to_string())
            .collect(),
        ..Filtered::default()
    };
    out.grouped = label.keys().map(|n| n.to_string()).collect();
    for g in label.values() {
        *out.by_group.entry(g.clone()).or_default() += 1;
    }
    for ((line, l), c) in lines.iter().zip(&parsed).zip(&candidates) {
        let gone: Vec<&str> = c.iter().copied().filter(|n| left.contains(n)).collect();
        if gone.is_empty() {
            out.lines.push(line.clone());
            out.bare.push(line.clone());
            continue;
        }
        // A filter goes when every test it matches is left out.
        let filters: Vec<&str> = l
            .filters
            .iter()
            .copied()
            .filter(|f| {
                let mut of = c.iter().filter(|n| n.contains(f)).peekable();
                of.peek().is_none() || !of.all(|n| left.contains(n))
            })
            .collect();
        let emptied = if l.filters.is_empty() {
            // A whole package also runs its doc tests.
            gone.len() == c.len() && !l.all_targets()
        } else {
            filters.is_empty()
        };
        if emptied {
            continue;
        }
        let join = |args: &[&str]| {
            if args.is_empty() {
                l.head.to_string()
            } else {
                format!("{} -- {}", l.head, args.join(" "))
            }
        };
        out.bare.push(join(&filters));
        let mut args = filters.clone();
        for n in &gone {
            if filters.is_empty() || filters.iter().any(|f| n.contains(f)) {
                args.extend(["--skip", n]);
            }
        }
        let mut with = join(&args);
        // In develop an unmeasured test is left out anyway, so naming what runs misses none
        // that would run: take the shorter of the two.
        if l.filters.is_empty() && plan.step == Step::Develop {
            let mut run = vec!["--exact"];
            run.extend(c.iter().copied().filter(|n| !left.contains(n) && plain(n)));
            if run.len() > 1 {
                let run = join(&run);
                if run.len() < with.len() {
                    with = run;
                }
            }
        }
        out.lines.push(with);
    }
    out
}

/// What `build` makes of `plan`, its list of tests left out shortened until `fits` accepts it:
/// the slowest by recorded time stay left out, three quarters of the list at each try, and a test
/// with no recorded time goes first. A test taken off the list runs. `build` also gives what it
/// left out. `None` when no list that leaves something out fits.
pub(crate) fn fit_left_out<T>(
    plan: &mut Plan<'_>,
    mut build: impl FnMut(&Plan<'_>) -> (T, Filtered),
    fits: impl Fn(&T) -> bool,
) -> Option<(T, Filtered)> {
    let (made, full) = build(plan);
    if fits(&made) {
        return Some((made, full));
    }
    // A pick that does not fit with nothing left out cannot be helped by a shorter list.
    let mut none = Plan {
        d: plan.d,
        project: plan.project,
        suites: plan.suites.clone(),
        step: plan.step,
        forced: plan.forced.clone(),
        credited: Default::default(),
    };
    none.forced.extend(full.left.iter().cloned());
    if !fits(&build(&none).0) {
        return None;
    }
    let mut times = BTreeMap::<String, f64>::new();
    for suite in &plan.suites {
        let rows = plan.d.store.test_group_rows(plan.project, Some(suite));
        for r in rows.unwrap_or_default() {
            if let Some(ms) = r.mean_ms {
                times.entry(r.test).or_insert(ms);
            }
        }
    }
    let ms = |n: &String| times.get(n).copied().unwrap_or(-1.0);
    let mut order = full.left.clone();
    order.sort_by(|a, b| ms(b).total_cmp(&ms(a)).then_with(|| a.cmp(b)));
    while !order.is_empty() {
        for n in order.split_off(order.len() * 3 / 4) {
            plan.credited.remove(&n);
            plan.forced.insert(n);
        }
        let (made, mut f) = build(plan);
        if f.left.is_empty() {
            break;
        }
        if fits(&made) {
            let grouped = |f: &Filtered| f.by_group.values().sum::<usize>();
            f.unfit_grouped = grouped(&full).saturating_sub(grouped(&f));
            f.unfit_credited = full.credited.saturating_sub(f.credited);
            return Some((made, f));
        }
    }
    None
}

/// The tests of the worktree that `lines` picks: those of the targets a line names, or those its
/// filters match.
pub fn names_of(pkgs: &[Pkg], known: &[Known], lines: &[String]) -> BTreeSet<String> {
    let parsed: Vec<Line<'_>> = lines.iter().map(|l| Line::parse(l)).collect();
    known
        .iter()
        .filter(|k| {
            let Some(at) = target_of(pkgs, &k.path) else {
                return false;
            };
            parsed.iter().any(|l| {
                !l.doc
                    && l.reaches(&at)
                    && (l.filters.is_empty() || l.filters.iter().any(|f| k.full.contains(f)))
            })
        })
        .map(|k| k.full.clone())
        .collect()
}

/// The full names of the tests the change adds or edits: every test fn whose lines differ from
/// the merge base with `base_ref`, committed or not.
pub fn changed_tests(wt: &Path, base_ref: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let git = |args: &[&str]| mason_landing::git::run(wt, args).ok();
    let Some(base) = git(&["merge-base", base_ref, "HEAD"]) else {
        return out;
    };
    let diff = git(&[
        "diff",
        "-U0",
        "--no-color",
        "--no-ext-diff",
        base.trim(),
        "--",
        "*.rs",
    ])
    .unwrap_or_default();
    // File to its changed lines on the new side; `None`: a new file, all of it.
    let mut changed: BTreeMap<String, Option<Vec<(u32, u32)>>> = BTreeMap::new();
    let mut file = String::new();
    for line in diff.lines() {
        if let Some(f) = line.strip_prefix("+++ ") {
            file = f.strip_prefix("b/").unwrap_or(f).to_string();
        } else if let Some(h) = line.strip_prefix("@@ ") {
            let new = h.split(' ').find_map(|w| w.strip_prefix('+')).unwrap_or("");
            let (at, n) = new.split_once(',').unwrap_or((new, "1"));
            let (Ok(at), Ok(n)) = (at.parse::<u32>(), n.parse::<u32>()) else {
                continue;
            };
            let e = changed.entry(file.clone()).or_insert_with(|| Some(vec![]));
            if let Some(r) = e {
                r.push((at, at + n.max(1) - 1));
            }
        }
    }
    let new = git(&["ls-files", "--others", "--exclude-standard", "--", "*.rs"]);
    for f in new.unwrap_or_default().lines() {
        changed.insert(f.to_string(), None);
    }
    for (file, ranges) in changed {
        let Ok(text) = std::fs::read_to_string(wt.join(&file)) else {
            continue;
        };
        let names: BTreeSet<String> = crate::affected::fn_spans(&text)
            .into_iter()
            .filter(|(_, start, end)| {
                // The attributes above a fn are part of it.
                let start = start.saturating_sub(2);
                ranges
                    .as_ref()
                    .is_none_or(|r| r.iter().any(|(a, b)| *a <= *end && *b >= start))
            })
            .map(|(name, ..)| name)
            .collect();
        let mut tests = vec![];
        crate::filtercheck::scan_file(&file, &text, &mut tests);
        out.extend(
            tests
                .into_iter()
                .filter(|t| names.contains(&t.name))
                .map(|t| t.full),
        );
    }
    out
}

/// The workspace's packages, as the selection reads them.
pub fn packages_of(wt: &Path) -> Option<Vec<Pkg>> {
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
    let meta = serde_json::from_slice(&out.stdout).ok()?;
    crate::affected::packages(&meta, &std::fs::canonicalize(wt).ok()?)
}
