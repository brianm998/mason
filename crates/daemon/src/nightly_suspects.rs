// SPDX-License-Identifier: GPL-3.0-or-later

//! The suspects of a red nightly (task 3561): the open debts of tasks landed since the last green
//! full test whose changed files the red tests cover, so the fix task starts from the likely
//! cause. Pure: the red tests, the debts with their changed files and the two coverage maps go
//! in, an ordered list comes out. Unknown coverage is "may be", never "not this one".

use crate::covmap::CoverageMap;
use crate::exitcov::ExitMap;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// An open debt of a task landed in the range, with the files that task changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebtChange {
    pub task: u64,
    pub debt: u64,
    pub scope: String,
    pub files: Vec<String>,
}

/// A debt whose task's changes reach red tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspect {
    pub task: u64,
    pub debt: u64,
    pub scope: String,
    /// The red tests it covers, sorted.
    pub covers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Suspects {
    /// Most covered red tests first.
    pub named: Vec<Suspect>,
    /// `(task, debt, scope)` whose coverage could not be answered.
    pub unknown: Vec<(u64, u64, String)>,
    /// Debts that reach none of the red tests.
    pub other: usize,
}

#[derive(PartialEq, Eq)]
enum Reach {
    Yes,
    No,
    Unknown,
}

fn is_exit(name: &str) -> bool {
    name.starts_with("scripts/exit/")
        || (name.starts_with('s')
            && name.len() > 1
            && name[1..].chars().all(|c| c.is_ascii_digit()))
}

fn exit_path(name: &str) -> String {
    if name.contains('/') {
        name.to_string()
    } else {
        format!("scripts/exit/{}.sh", name.trim_end_matches(".sh"))
    }
}

fn exit_reach(m: Option<&ExitMap>, name: &str, files: &[String]) -> Reach {
    let Some(e) = m.and_then(|m| m.scripts.get(&exit_path(name)).map(|e| (m, e))) else {
        return Reach::Unknown;
    };
    let (m, e) = e;
    let mut unknown = false;
    for f in files {
        if e.files.contains(f) || e.reads.contains(f) {
            return Reach::Yes;
        }
        if !m.traced && !m.knows_file(f) {
            unknown = true;
        }
    }
    if unknown {
        Reach::Unknown
    } else {
        Reach::No
    }
}

fn cargo_reach(m: Option<&CoverageMap>, name: &str, files: &[String]) -> Reach {
    let Some(m) = m else {
        return Reach::Unknown;
    };
    let bins: Vec<&String> = m
        .bins
        .keys()
        .filter(|b| m.tests_of_bin(b).any(|t| t == name))
        .collect();
    if bins.is_empty() {
        return Reach::Unknown;
    }
    let set: std::collections::BTreeSet<String> = files.iter().cloned().collect();
    let mut unknown = false;
    for b in bins {
        if m.tests_in_files(b, &set).contains(name) {
            return Reach::Yes;
        }
        for f in files {
            let hit = m.tests_reading(b, f).contains(name);
            if hit {
                return Reach::Yes;
            }
        }
    }
    for f in files {
        // A file the map has never seen: nothing measured it.
        if !m.knows(f) {
            unknown = true;
        }
    }
    if unknown {
        Reach::Unknown
    } else {
        Reach::No
    }
}

/// Rank the debts by how many of the `red` tests their changes reach.
pub fn suspects(
    red: &[String],
    debts: &[DebtChange],
    cov: Option<&CoverageMap>,
    exit: Option<&ExitMap>,
) -> Suspects {
    let mut out = Suspects::default();
    for d in debts {
        let mut covers = vec![];
        let mut unknown = red.is_empty();
        for t in red {
            let r = if is_exit(t) {
                exit_reach(exit, t, &d.files)
            } else {
                cargo_reach(cov, t, &d.files)
            };
            match r {
                Reach::Yes => covers.push(t.clone()),
                Reach::Unknown => unknown = true,
                Reach::No => {}
            }
        }
        covers.sort();
        if !covers.is_empty() {
            out.named.push(Suspect {
                task: d.task,
                debt: d.debt,
                scope: d.scope.clone(),
                covers,
            });
        } else if unknown {
            out.unknown.push((d.task, d.debt, d.scope.clone()));
        } else {
            out.other += 1;
        }
    }
    out.named.sort_by(|a, b| {
        b.covers
            .len()
            .cmp(&a.covers.len())
            .then(a.task.cmp(&b.task))
    });
    out.unknown.sort();
    out
}

/// The text at the top of a fix task's body; empty when there is nothing to say.
pub fn render(s: &Suspects) -> String {
    if s.named.is_empty() && s.unknown.is_empty() && s.other == 0 {
        return String::new();
    }
    let mut l = vec!["Suspects: open debts of tasks landed since the last green full test whose changes reach the failing tests.".to_string()];
    for x in &s.named {
        l.push(format!(
            "- #{} (debt #{}, {}): covers {}",
            x.task,
            x.debt,
            x.scope,
            x.covers.join(", ")
        ));
    }
    if !s.unknown.is_empty() {
        l.push("Coverage unknown, so they may be the cause:".into());
        for (t, d, sc) in &s.unknown {
            l.push(format!("- #{t} (debt #{d}, {sc}): coverage unknown"));
        }
    }
    if s.other > 0 {
        l.push(format!(
            "{} other open debts in the range don't reach these tests.",
            s.other
        ));
    }
    l.join("\n")
}

/// Maps a test sets in place of the files on disk (the daemon's own tests only).
static MAPS: Mutex<Option<(CoverageMap, ExitMap)>> = Mutex::new(None);

#[doc(hidden)]
pub fn set_maps_for_test(m: Option<(CoverageMap, ExitMap)>) {
    *MAPS.lock().unwrap() = m;
}

/// The two maps now: the test override, else the files the daemon keeps.
pub fn load_maps(now_secs: u64) -> (Option<CoverageMap>, Option<ExitMap>) {
    if let Some((c, e)) = MAPS.lock().unwrap().clone() {
        return (Some(c), Some(e));
    }
    (
        crate::covmap::load_fresh(now_secs),
        crate::exitcov::load_fresh(now_secs),
    )
}

/// Group the files by task from `(task, file)` pairs.
pub fn by_task(pairs: &[(u64, Vec<String>)]) -> BTreeMap<u64, Vec<String>> {
    let mut m: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for (t, f) in pairs {
        m.entry(*t).or_default().extend(f.iter().cloned());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exitcov::Entry;

    fn debt(task: u64, files: &[&str]) -> DebtChange {
        DebtChange {
            task,
            debt: task * 10,
            scope: "suite:cargo".into(),
            files: files.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn cov() -> CoverageMap {
        let mut m = CoverageMap::new("c", 1);
        m.bins.insert("p/lib".into(), "src/lib.rs".into());
        m.insert_test(
            "p/lib",
            "a::red",
            &["src/a.rs::f".to_string()].into_iter().collect(),
            &Default::default(),
        );
        m.insert_test(
            "p/lib",
            "b::other",
            &["src/b.rs::g".to_string()].into_iter().collect(),
            &Default::default(),
        );
        m
    }

    #[test]
    fn a_debt_whose_task_changed_a_file_the_red_test_covers_is_named_first() {
        let s = suspects(
            &["a::red".into()],
            &[debt(1, &["src/b.rs"]), debt(2, &["src/a.rs"])],
            Some(&cov()),
            None,
        );
        assert_eq!(s.named.len(), 1);
        assert_eq!(s.named[0].task, 2);
        assert_eq!(s.named[0].covers, ["a::red"]);
        let text = render(&s);
        assert!(
            text.contains("- #2 (debt #20, suite:cargo): covers a::red"),
            "{text}"
        );
        assert!(text.find("#2 ").unwrap() < text.find("other open debts").unwrap());
    }

    #[test]
    fn a_debt_whose_coverage_is_unknown_is_listed_as_unknown_not_dropped() {
        // The test is not in the map at all.
        let s = suspects(
            &["z::new".into()],
            &[debt(3, &["src/a.rs"])],
            Some(&cov()),
            None,
        );
        assert!(s.named.is_empty());
        assert_eq!(s.unknown.len(), 1);
        assert_eq!(s.other, 0);
        // A file the map has never seen.
        let s = suspects(
            &["a::red".into()],
            &[debt(4, &["src/new.rs"])],
            Some(&cov()),
            None,
        );
        assert_eq!(s.unknown.len(), 1);
        // No map.
        let s = suspects(&["a::red".into()], &[debt(5, &["src/a.rs"])], None, None);
        assert_eq!(s.unknown, [(5, 50, "suite:cargo".to_string())]);
        assert!(render(&s).contains("coverage unknown"));
    }

    #[test]
    fn a_debt_whose_task_reaches_none_of_the_red_tests_is_only_counted() {
        let s = suspects(
            &["a::red".into()],
            &[debt(1, &["src/b.rs"]), debt(2, &["src/b.rs"])],
            Some(&cov()),
            None,
        );
        assert!(s.named.is_empty() && s.unknown.is_empty());
        assert_eq!(s.other, 2);
        let text = render(&s);
        assert!(text.contains("2 other open debts in the range don't reach these tests."));
        assert!(!text.contains("#1 "));
    }

    #[test]
    fn an_exit_script_red_uses_the_exit_script_coverage() {
        let mut m = ExitMap {
            traced: true,
            ..Default::default()
        };
        m.scripts.insert(
            "scripts/exit/s12.sh".into(),
            Entry {
                files: ["src/a.rs".to_string()].into_iter().collect(),
                ..Default::default()
            },
        );
        let red = ["scripts/exit/s12.sh".to_string()];
        let s = suspects(
            &red,
            &[debt(1, &["src/a.rs"]), debt(2, &["src/b.rs"])],
            None,
            Some(&m),
        );
        assert_eq!(s.named.len(), 1);
        assert_eq!(s.named[0].task, 1);
        assert_eq!(s.other, 1);
        // A script the map does not hold is unknown.
        let s = suspects(
            &["scripts/exit/s99.sh".into()],
            &[debt(1, &["src/a.rs"])],
            None,
            Some(&m),
        );
        assert_eq!(s.unknown.len(), 1);
    }
}
