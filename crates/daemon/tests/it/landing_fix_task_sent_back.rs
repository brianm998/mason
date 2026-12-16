// SPDX-License-Identifier: GPL-3.0-or-later

//! #2920: the base is red until the base-fix task lands. When the fix task's batch is red on the
//! base alone, the fix did not fix it: the task goes back with the real errors and no new freeze
//! is raised. A red with a vacuous suite, or one named suite that is green at the base, is not the
//! base's.

use mason_daemon::landing::{red_is_vacuous, reproduces_at_base, RedShape};
use std::collections::{BTreeMap, BTreeSet};

fn shape(failed: &[&str], failing: &[(&str, &[&str])], errors: &[(&str, &str)]) -> RedShape {
    RedShape {
        failed: failed
            .iter()
            .map(|s| s.to_string())
            .collect::<BTreeSet<_>>(),
        failing: failing
            .iter()
            .map(|(s, t)| (s.to_string(), t.iter().map(|x| x.to_string()).collect()))
            .collect::<BTreeMap<_, _>>(),
        errors: errors
            .iter()
            .map(|(s, e)| (s.to_string(), e.to_string()))
            .collect(),
    }
}

#[test]
fn one_vacuous_red_and_one_named_red_green_at_the_base_is_not_base_red() {
    let batch = shape(
        &["unit", "build"],
        &[("unit", &["a::t"])],
        &[("build", "`build` proved nothing: 0 test(s) ran")],
    );
    assert!(red_is_vacuous(&batch));
    // The named suite is red at the base, the vacuous one is not: not every red reproduces.
    let base_failed = BTreeSet::from(["unit".to_string()]);
    let base_failing = BTreeMap::from([("unit".to_string(), vec!["a::t".to_string()])]);
    assert!(!reproduces_at_base(&batch, &base_failed, &base_failing));
    // A named suite that is green at the base does not reproduce either.
    let named = shape(&["unit"], &[("unit", &["a::t"])], &[]);
    assert!(!reproduces_at_base(
        &named,
        &BTreeSet::new(),
        &BTreeMap::new()
    ));
    // Every suite named and red there: it does.
    assert!(reproduces_at_base(&named, &base_failed, &base_failing));
}
