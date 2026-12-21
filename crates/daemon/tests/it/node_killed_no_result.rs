// SPDX-License-Identifier: GPL-3.0-or-later

//! #3526: a node job ended by a kill signal well before its limit, whose log names no failing
//! test, is no result: it is run again once and never charged to the batch. The verdict is
//! the pure `is_killed_no_result`, fed what the node's answer carries. No timing assertions.

use mason_daemon::node_exec::{is_killed_no_result, is_no_result};

/// The shape of batch #2069's log: partway through the `it` binary, two tests slow, no result line.
const LOG: &str = "running 2580 tests\n\
test ci_network::a_read_that_keeps_failing_holds_the_batch has been running for over 60 seconds\n\
test ci_schedule::a_job_an_open_task_already_names_is_not_filed_again has been running for over 60 seconds\n";

#[test]
fn a_suite_killed_on_the_node_is_run_again_once_and_not_charged_to_the_batch() {
    // Signal 9 at 30% of the limit: not timed out, so the old rule never applied.
    assert!(!is_no_result(false, LOG));
    // Now it is no result, so the run is made again once rather than judged red.
    assert!(is_killed_no_result(-1, 9, false, None, LOG));
    // A named failing test is still a result.
    let failed = format!("{LOG}test a::b ... FAILED\n");
    assert!(!is_killed_no_result(-1, 9, false, None, &failed));
    // A crash is still a result.
    assert!(!is_killed_no_result(-1, 11, false, None, LOG));
}
