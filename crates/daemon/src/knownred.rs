// SPDX-License-Identifier: GPL-3.0-or-later

//! Known-red tests: the tests that are red for reasons that are not the task's, and what
//! every path that runs tests does with them (s281). Pure logic over a small interface.
//!
//! The interface is [`KnownRed`]: "which tests are known red for this suite or step". Today
//! it is backed by the `quarantine` table ([`QuarantineLedger`]; its `reason` stands for the
//! fix). The known-red ledger of #280 adds a `fix_task` and automatic entries to that same
//! table; it only has to implement [`KnownRed`] (or fill `Known::fix`) to be picked up here.

use mason_store::Store;

/// One test known to be red, and where its fix is tracked (free text such as `task #12`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    pub test: String,
    pub fix: Option<String>,
}

/// Which tests are known red for `scope` (a suite name, or a test step's name).
pub trait KnownRed {
    fn known(&self, scope: &str) -> Vec<Known>;
}

/// The quarantine table, unexpired entries only.
pub struct QuarantineLedger<'a> {
    pub store: &'a Store,
    pub now_ms: u64,
}

impl KnownRed for QuarantineLedger<'_> {
    fn known(&self, scope: &str) -> Vec<Known> {
        self.store
            .quarantined(self.now_ms)
            .unwrap_or_default()
            .into_iter()
            .filter(|q| q.0 == scope)
            .map(|q| Known {
                test: q.1,
                fix: Some(q.4).filter(|r| !r.trim().is_empty()),
            })
            .collect()
    }
}

/// The ledger of this daemon's store, for `scope`.
pub fn known_for(store: &Store, scope: &str) -> Vec<Known> {
    QuarantineLedger {
        store,
        now_ms: crate::daemon::now_ms(),
    }
    .known(scope)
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
        if r.source == "owner" && r.owner == "mason:exhausted" {
            if r.reason != fix {
                let _ = store.put_quarantine(scope, test, &r.owner, r.expires_at, fix, now);
            }
        } else if let Some(n) = fix.strip_prefix("task #").and_then(|n| n.parse::<u64>().ok()) {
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
        }
    }
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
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
        assert!(k.iter().any(|k| k.test == "s3" && k.fix.as_deref() == Some("mine")));
    }

    #[test]
    fn the_base_is_known_red_only_for_the_error_the_entry_records() {
        let held = vec![("t".to_string(), "thread 't' panicked at x.rs:1:1: red".to_string())];
        let tests = s(&["t"]);
        let same = vec![("t".to_string(), "thread 't' panicked at x.rs:9:2: red".to_string())];
        let other = vec![("t".to_string(), "thread 't' panicked at x.rs:1:1: other".to_string())];
        assert!(base_red_as_recorded(&held, &tests, &same));
        assert!(!base_red_as_recorded(&held, &tests, &other));
        assert!(!base_red_as_recorded(&held, &tests, &[]));
        assert!(!base_red_as_recorded(&held, &s(&["t", "u"]), &same));
        assert!(!base_red_as_recorded(&held, &[], &same));
        let bare = vec![("t".to_string(), String::new())];
        assert!(base_red_as_recorded(&bare, &tests, &other));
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
