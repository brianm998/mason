// SPDX-License-Identifier: GPL-3.0-or-later

//! Known-red tests: the tests that are red for reasons that are not the task's, and what
//! every path that runs tests does with them (s281).
//!
//! Every landing, debt and step judgment asks [`known_at`]: the unexpired quarantines of the
//! suite (owner and flaky, including those on probation) and its base-red ledger entries, under
//! the suite's own name and under `<suite>~ledger`, where a ledger re-run records them (#3566).
//! [`known_for`] is the quarantines alone: what may be left out of a run.

use mason_store::Store;

/// One test known to be red, and where its fix is tracked (free text such as `task #12`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    pub test: String,
    pub fix: Option<String>,
    /// `None`: a quarantine, which excuses by name. `Some`: a base-red ledger entry, with the
    /// error it was recorded with; it excuses only a failure that reads the same (#2387), or
    /// any failure when no error was recorded.
    pub base_error: Option<String>,
}

/// What is known red for `suite` now. `_base` is the commit being judged: no entry is tied to
/// one today, so it filters nothing.
pub fn known_at(store: &Store, suite: &str, _base: &str) -> Vec<Known> {
    known_at_time(store, suite, crate::daemon::now_ms())
}

/// [`known_at`] as of `now_ms`.
pub fn known_at_time(store: &Store, suite: &str, now_ms: u64) -> Vec<Known> {
    let rerun = format!("{suite}~ledger");
    let mut rows = store.ledger().unwrap_or_default();
    rows.retain(|r| (r.suite == suite || r.suite == rerun) && r.expires_at > now_ms);
    // A quarantine first: where both hold a test it excuses by name.
    rows.sort_by_key(|r| (r.source == "base", r.suite != suite));
    let mut known: Vec<Known> = vec![];
    for r in rows {
        let (base_error, fix) = match r.source.as_str() {
            "owner" | "flaky" => (None, Some(r.reason).filter(|x| !x.trim().is_empty())),
            // Excuses by name, as when it was written; a re-run may since have filed the next fix.
            "exhausted" => (
                None,
                r.fix_task
                    .map(|n| format!("task #{n}"))
                    .or(Some(r.reason).filter(|x| !x.trim().is_empty())),
            ),
            "base" => (
                // An entry from before the parser's placeholder stopped counting as an error.
                Some(r.first_error).map(|e| match e.as_str() {
                    crate::suites::NO_MESSAGE => String::new(),
                    _ => e,
                }),
                r.fix_task.map(|n| format!("task #{n}")),
            ),
            _ => continue,
        };
        match known.iter_mut().find(|k| k.test == r.test) {
            Some(k) => {
                if k.fix.is_none() {
                    k.fix = fix;
                }
            }
            None => known.push(Known {
                test: r.test,
                fix,
                base_error,
            }),
        }
    }
    known.sort_by(|a, b| a.test.cmp(&b.test));
    known
}

/// The quarantines of `suite`: what a run may leave out, and what is excused by name whatever it
/// says.
pub fn known_for(store: &Store, suite: &str) -> Vec<Known> {
    let mut k = known_at(store, suite, "");
    k.retain(|k| k.base_error.is_none());
    k
}

/// The base-red ledger entries of `known`, as `(test, recorded error)`.
pub fn base_entries(known: &[Known]) -> Vec<(String, String)> {
    known
        .iter()
        .filter_map(|k| Some((k.test.clone(), k.base_error.clone()?)))
        .collect()
}

/// The entries of `known` that excuse a failure reading as `errors` (`(test, first error)`)
/// says: every quarantine, and each base-red entry whose recorded error matches.
pub fn excusing(known: Vec<Known>, errors: &[(String, String)]) -> Vec<Known> {
    known
        .into_iter()
        .filter(|k| match &k.base_error {
            None => true,
            Some(was) => base_red_as_recorded(
                &[(k.test.clone(), was.clone())],
                std::slice::from_ref(&k.test),
                errors,
            ),
        })
        .collect()
}

/// How long an entry added by MASON itself stays without being proven green or renewed. The
/// quarantine table needs an expiry; #280's ledger lifts an entry by proof instead.
pub const AUTO_ENTRY_DAYS: u64 = 30;

/// Add `test` to the ledger for `scope`, with where its fix is tracked (`fix` is free text
/// such as `task #12`), unless it is already there. This is the one write the ledger gets
/// here; #280's ledger replaces it with `source = exhausted` and a `fix_task`.
pub fn add(store: &Store, scope: &str, test: &str, fix: &str) {
    let now = crate::daemon::now_ms();
    let rows = store.ledger().unwrap_or_default();
    if let Some(r) = rows.iter().find(|r| r.suite == scope && r.test == test) {
        // The caller found or filed this fix just now, so it is the live one: an entry still
        // naming a fix that landed moves to it (#3285). An owner's quarantine is left alone.
        if r.owner == "mason:exhausted" && matches!(r.source.as_str(), "owner" | "exhausted") {
            let named = r.fix_task.map(|n| format!("task #{n}"));
            if named.as_deref().unwrap_or(&r.reason) != fix {
                let _ = store.put_quarantine(scope, test, &r.owner, r.expires_at, fix, now);
            }
            let _ = store.ledger_adopt_exhausted();
        } else if let Some(n) = fix
            .strip_prefix("task #")
            .and_then(|n| n.parse::<u64>().ok())
        {
            let _ = store.ledger_set_fix(scope, test, n);
        }
        return;
    }
    let _ = store.put_quarantine(
        scope,
        test,
        "mason:exhausted",
        now + AUTO_ENTRY_DAYS * 86_400_000,
        fix,
        now,
    );
    let _ = store.ledger_adopt_exhausted();
}

/// Split failing tests into those that are the change's (`new`) and those in the ledger.
pub fn split<'a>(failing: &[String], known: &'a [Known]) -> (Vec<String>, Vec<&'a Known>) {
    let mut new = vec![];
    let mut excused: Vec<&Known> = vec![];
    for f in failing {
        match known.iter().find(|k| &k.test == f) {
            Some(k) => {
                if !excused.iter().any(|e| e.test == k.test) {
                    excused.push(k);
                }
            }
            None => new.push(f.clone()),
        }
    }
    (new, excused)
}

/// A failure is excused by the ledger only when it names at least one test and every one is
/// known. An unreadable red (no names) is never excused.
pub fn all_known(failing: &[String], known: &[Known]) -> bool {
    !failing.is_empty() && split(failing, known).0.is_empty()
}

/// `test: known red, not yours (fix: ...)` for each excused test.
pub fn lines(excused: &[&Known]) -> Vec<String> {
    excused
        .iter()
        .map(|k| match &k.fix {
            Some(f) => format!("{}: known red, not yours (fix: {f})", k.test),
            None => format!("{}: known red, not yours (no fix is tracked)", k.test),
        })
        .collect()
}

/// For `run_check`: a header naming every failing test that is known red, or `None`.
pub fn header(output: &str, known: &[Known]) -> Option<String> {
    let failing = crate::rerun::failing_names(output);
    let (_, excused) = split(&failing, known);
    if excused.is_empty() {
        return None;
    }
    Some(format!(
        "Known red, not yours: do not work on these tests.\n{}",
        lines(&excused)
            .iter()
            .map(|l| format!("  {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

/// For `run_check`: failing tests that also failed in develop's latest recorded result for
/// the suite (`develop` is its `(sha, failing tests)`), and are not already named as known
/// red. `None` when there are none.
pub fn red_on_develop_header(
    output: &str,
    develop: Option<&(String, Vec<String>)>,
    known: &[Known],
) -> Option<String> {
    let (sha, red) = develop?;
    let failing = crate::rerun::failing_names(output);
    let hit: Vec<&String> = failing
        .iter()
        .filter(|f| red.contains(f) && !known.iter().any(|k| &k.test == *f))
        .collect();
    if hit.is_empty() {
        return None;
    }
    let short = &sha[..sha.len().min(10)];
    Some(
        hit.iter()
            .map(|t| {
                format!(
                    "  {t}: red on develop at {short} too: not your change; merge develop when it is fixed."
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// True when every one of `tests` is on the ledger as red on the base and the batch's own red of
/// it reads the way the entry records (#2387): `held` is the ledger's `(test, recorded error)`,
/// `seen` the batch run's `(test, first failure line)`. An entry with no error recorded matches
/// by name; a test with an entry but a different message is the batch's, so the base is not
/// known red for it and the search must run (#3138 skipped the search on the name alone).
pub fn base_red_as_recorded(
    held: &[(String, String)],
    tests: &[String],
    seen: &[(String, String)],
) -> bool {
    !tests.is_empty()
        && tests.iter().all(|t| {
            let Some((_, was)) = held.iter().find(|(n, _)| n == t) else {
                return false;
            };
            if was.trim().is_empty() {
                return true;
            }
            let was = mason_testing::basered::normalise(was.lines().next().unwrap_or(""));
            !was.is_empty()
                && seen
                    .iter()
                    .any(|(n, e)| n == t && mason_testing::basered::normalise(e) == was)
        })
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The suite's command without `tests`: its `skip` template with `{tests}` (the quoted names)
/// and `{skips}` (`--skip 'a' --skip 'b'`) filled in. `None` when there is nothing to skip.
pub fn skip_command(template: &str, tests: &[String]) -> Option<String> {
    if tests.is_empty() {
        return None;
    }
    let names = tests.iter().map(|t| quote(t)).collect::<Vec<_>>();
    let skips = names
        .iter()
        .map(|n| format!("--skip {n}"))
        .collect::<Vec<_>>();
    Some(
        template
            .replace("{tests}", &names.join(" "))
            .replace("{skips}", &skips.join(" ")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(t: &str, fix: Option<&str>) -> Known {
        Known {
            test: t.into(),
            fix: fix.map(String::from),
            base_error: None,
        }
    }
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_stored_parser_placeholder_is_read_as_no_recorded_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        let now = crate::daemon::now_ms();
        let seen = |test: &str, error: &str| {
            store
                .ledger_seen_red_with("s", test, "base", "abc", now, error, "p", now + 60_000)
                .unwrap();
        };
        seen("old", crate::suites::NO_MESSAGE);
        seen("new", "panicked at x");
        let held = base_entries(&known_at_time(&store, "s", now));
        let want = |t: &str, e: &str| (t.to_string(), e.to_string());
        assert_eq!(held, [want("new", "panicked at x"), want("old", "")]);
    }

    #[test]
    fn adding_an_existing_entry_with_a_landed_fix_points_it_at_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        store
            .ledger_seen_red("exit-scripts", "s1", "base", "abc", crate::daemon::now_ms())
            .unwrap();
        let fix = |s: &Store| {
            s.ledger()
                .unwrap()
                .into_iter()
                .find(|r| r.suite == "exit-scripts" && r.test == "s1")
                .unwrap()
                .fix_task
        };
        store.ledger_set_fix("exit-scripts", "s1", 10).unwrap();
        assert_eq!(fix(&store), Some(10));
        add(&store, "exit-scripts", "s1", "task #11");
        assert_eq!(fix(&store), Some(11));
        // An entry MASON added itself carries its fix in the reason.
        add(&store, "exit-scripts", "s2", "task #12");
        add(&store, "exit-scripts", "s2", "task #13");
        let k = known_for(&store, "exit-scripts");
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].fix.as_deref(), Some("task #13"));
        // An owner's quarantine keeps its reason.
        store
            .put_quarantine("exit-scripts", "s3", "owner", u64::MAX / 4, "mine", 1)
            .unwrap();
        add(&store, "exit-scripts", "s3", "task #14");
        let k = known_for(&store, "exit-scripts");
        assert!(k
            .iter()
            .any(|k| k.test == "s3" && k.fix.as_deref() == Some("mine")));
    }

    #[test]
    fn the_base_is_known_red_only_for_the_error_the_entry_records() {
        let held = vec![(
            "t".to_string(),
            "thread 't' panicked at x.rs:1:1: red".to_string(),
        )];
        let tests = s(&["t"]);
        let same = vec![(
            "t".to_string(),
            "thread 't' panicked at x.rs:9:2: red".to_string(),
        )];
        let other = vec![(
            "t".to_string(),
            "thread 't' panicked at x.rs:1:1: other".to_string(),
        )];
        assert!(base_red_as_recorded(&held, &tests, &same));
        assert!(!base_red_as_recorded(&held, &tests, &other));
        assert!(!base_red_as_recorded(&held, &tests, &[]));
        assert!(!base_red_as_recorded(&held, &s(&["t", "u"]), &same));
        assert!(!base_red_as_recorded(&held, &[], &same));
        let bare = vec![("t".to_string(), String::new())];
        assert!(base_red_as_recorded(&bare, &tests, &other));
    }

    #[test]
    fn known_at_joins_quarantines_and_base_entries_under_both_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        store
            .put_flaky_quarantine("u", "a", "mason", 100, "task #1", "", 1)
            .unwrap();
        store
            .ledger_seen_red_with("u~ledger", "a", "base", "abc", 1, "boom", "", 100)
            .unwrap();
        store
            .ledger_seen_red_with("u~ledger", "b", "base", "abc", 1, "bang", "", 100)
            .unwrap();
        store.ledger_set_fix("u~ledger", "b", 9).unwrap();
        let known = known_at_time(&store, "u", 2);
        assert_eq!(known.len(), 2);
        assert_eq!(known[0].base_error, None, "the quarantine wins");
        assert_eq!(known[0].fix.as_deref(), Some("task #1"));
        assert_eq!(known[1].fix.as_deref(), Some("task #9"));
        assert_eq!(base_entries(&known), vec![("b".into(), "bang".into())]);
        let names = |e: &str| -> Vec<String> {
            excusing(known.clone(), &[("b".into(), e.into())])
                .into_iter()
                .map(|k| k.test)
                .collect()
        };
        assert_eq!(names("bang"), s(&["a", "b"]));
        assert_eq!(names("other"), s(&["a"]));
        assert!(known_at_time(&store, "u", 100).is_empty(), "expired");
    }

    #[test]
    fn a_known_and_a_new_failure_are_told_apart() {
        let known = [k("a::old", Some("task #7"))];
        let (new, excused) = split(&s(&["a::old", "b::new"]), &known);
        assert_eq!(new, s(&["b::new"]));
        assert_eq!(
            lines(&excused),
            vec!["a::old: known red, not yours (fix: task #7)"]
        );
        assert!(!all_known(&s(&["a::old", "b::new"]), &known));
        assert!(all_known(&s(&["a::old"]), &known));
        assert!(
            !all_known(&[], &known),
            "a red with no names is never excused"
        );
    }

    #[test]
    fn run_check_output_names_the_known_red_test_and_its_fix() {
        let known = [k("a::old", Some("task #7"))];
        let out = "test a::old ... FAILED\ntest b::ok ... ok\n";
        let h = header(out, &known).unwrap();
        assert!(h.contains("a::old") && h.contains("task #7") && h.contains("do not work"));
        assert!(header("test c::x ... FAILED\n", &known).is_none());
    }

    #[test]
    fn a_test_red_on_develop_is_named() {
        let dev = ("abcdef0123456789".to_string(), s(&["a::bad"]));
        let out = "test a::bad ... FAILED\ntest b::mine ... FAILED\n";
        let h = red_on_develop_header(out, Some(&dev), &[]).unwrap();
        assert!(h.contains("a::bad: red on develop at abcdef0123 too: not your change"));
        assert!(!h.contains("b::mine"));
        let passed = ("abcdef0123".to_string(), vec![]);
        assert!(red_on_develop_header(out, Some(&passed), &[]).is_none());
        assert!(red_on_develop_header(out, None, &[]).is_none());
        assert!(red_on_develop_header(out, Some(&dev), &[k("a::bad", None)]).is_none());
    }

    #[test]
    fn the_skip_template_carries_exact_quoted_names() {
        let t = "cargo test -- --exact {skips}";
        assert_eq!(
            skip_command(t, &s(&["a::old", "it's"])).unwrap(),
            "cargo test -- --exact --skip 'a::old' --skip 'it'\\''s'"
        );
        assert_eq!(skip_command("run {tests}", &s(&["a"])).unwrap(), "run 'a'");
        assert!(skip_command(t, &[]).is_none());
    }
}
