// SPDX-License-Identifier: GPL-3.0-or-later

//! #1993: a suite with `github = false` is never placed on GitHub. A run no task owns (a landing
//! tier, a bisect half, a base run, a debt) is placed from the global switch and the suite's own
//! rules; with the switch at `remote` and no node to take it, a plain suite goes to GitHub and the
//! keyed one stays on this Mac, even when a test forces the project remote. No duration is asserted.

use crate::support;
use mason_daemon::place::{set_global, Mode};
use mason_daemon::remote::{executor_for, Executor, Kind};
use mason_testing::{ParserKind, Suite};
use support::*;

const REMOTE_RUNS: &str =
    "[remote_runs]\nkind = \"github-actions\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T1993_TOKEN\"\n";

#[test]
fn a_landing_run_of_a_suite_that_rules_github_out_stays_here_when_no_node_can_take_it() {
    std::env::set_var("MASON_T1993_TOKEN", "x");
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", "true", REMOTE_RUNS);
    let d = s.start();
    set_global(&d, Mode::Remote, "brian").unwrap();

    let plain = Suite::new("plain", "true", ParserKind::Tap);
    let mut keyed = Suite::new("keyed", "true", ParserKind::Tap);
    keyed.github = false;

    // No task owns the run (a landing tier): the switch and the suite's rules decide.
    let on_plain = executor_for(&d, "scratch", Kind::Suite, Some((None, &plain)));
    assert!(
        matches!(on_plain, Executor::GitHub { .. }),
        "the plain suite goes to GitHub: {on_plain:?}"
    );
    let on_keyed = executor_for(&d, "scratch", Kind::Suite, Some((None, &keyed)));
    assert_eq!(
        on_keyed,
        Executor::Local,
        "no node: the keyed suite runs here"
    );
}
